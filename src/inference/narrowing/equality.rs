//! Narrowing from equality, record keys, and `respond_to?`.

use crate::inference::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordKeyPresence {
    Required,
    Absent,
    Unknown,
}

impl<'a> InferenceEngine<'a> {
    /// `subject&.m` is nil when `subject` is nil, so a non-nil result proves `subject` is
    /// non-nil. `non_nil_on_then` picks the branch where the call result is non-nil.
    pub(in crate::inference) fn safe_navigation_receiver_narrowing(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
        non_nil_on_then: bool,
    ) -> Option<CondNarrowing> {
        let call = node.as_call_node()?;
        if !call.is_safe_navigation() {
            return None;
        }
        let subject = Self::extract_narrow_subject_in_scope(&call.receiver()?, scope)?;
        let current = self.resolve_subject_input_type(class_name, scope, &subject)?;
        let non_nil = Self::non_nil_subject_type(&current);
        let (then_ty, else_ty) = if non_nil_on_then {
            (non_nil, Some(current))
        } else {
            (Some(current), non_nil)
        };
        Some(CondNarrowing {
            subject,
            then_ty,
            else_ty,
        })
    }

    pub(in crate::inference) fn narrowing_with_default_negation(
        &self,
        class_name: &str,
        scope: &Scope,
        subject: NarrowSubject,
        then_ty: Type,
    ) -> CondNarrowing {
        let else_ty = self.negate_narrowing(class_name, scope, &subject, &then_ty);
        CondNarrowing {
            subject,
            then_ty: Some(then_ty),
            else_ty,
        }
    }

    pub(in crate::inference) fn extract_equality_condition_narrowing(
        &self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        method: &str,
        _parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Type)> {
        let args = call.arguments()?;
        let first_arg = args.arguments().iter().next()?;
        let receiver = call.receiver()?;

        if let Some((var_name, narrowed)) = self.extract_record_discriminant_equality_narrowing(
            class_name, &receiver, &first_arg, method, scope,
        ) {
            return Some((var_name, narrowed));
        }

        let (var_name, literal_ty) =
            if let Some(var_name) = Self::extract_local_var_name_in_scope(&receiver, scope) {
                (
                    var_name,
                    Self::literal_singleton_type_from_node(&first_arg)?,
                )
            } else {
                let var_name = Self::extract_local_var_name_in_scope(&first_arg, scope)?;
                (var_name, Self::literal_singleton_type_from_node(&receiver)?)
            };

        if method == "==" {
            let narrowed = scope
                .get(&var_name)
                .and_then(|current| Self::numeric_equality_narrowing(current, &literal_ty))
                .unwrap_or(literal_ty);
            return Some((var_name, narrowed));
        }

        self.negate_narrowing(
            class_name,
            scope,
            &NarrowSubject::Local(var_name.clone()),
            &literal_ty,
        )
        .map(|remaining| (var_name, remaining))
    }

    /// Numeric `==` crosses classes: `1 == 1.0`, so an Integer stays an Integer under `== 1.0`.
    /// Returns `None` when no arm has a numeric class other than the literal's.
    fn numeric_equality_narrowing(current: &Type, literal: &Type) -> Option<Type> {
        if !Self::is_numeric_value_type(literal) {
            return None;
        }
        let arms = match current {
            Type::Union(parts) => parts.as_slice(),
            single => std::slice::from_ref(single),
        };
        let is_same_class = |arm: &Type| {
            matches!(
                (arm, literal),
                (
                    Type::Integer | Type::LiteralInteger(_),
                    Type::LiteralInteger(_)
                ) | (Type::Float | Type::LiteralFloat(_), Type::LiteralFloat(_))
            )
        };
        if !arms
            .iter()
            .any(|arm| Self::is_numeric_value_type(arm) && !is_same_class(arm))
        {
            return None;
        }
        let narrowed = arms
            .iter()
            .filter(|arm| {
                Self::is_numeric_value_type(arm)
                    && Self::numeric_value_equality(arm, literal) != Some(false)
            })
            .map(|arm| {
                if is_same_class(arm) {
                    literal.clone()
                } else {
                    arm.clone()
                }
            })
            .collect::<Vec<_>>();
        Some(if narrowed.is_empty() {
            Type::Bot
        } else {
            Type::from_type_vec(narrowed)
        })
    }

    fn extract_record_discriminant_equality_narrowing(
        &self,
        class_name: &str,
        left: &Node<'_>,
        right: &Node<'_>,
        method: &str,
        scope: &Scope,
    ) -> Option<(String, Type)> {
        let ((var_name, key), literal_ty) =
            if let Some(target) = Self::extract_record_index_local_target(left, scope) {
                (target, Self::literal_singleton_type_from_node(right)?)
            } else {
                let target = Self::extract_record_index_local_target(right, scope)?;
                (target, Self::literal_singleton_type_from_node(left)?)
            };

        let current = self.resolve_narrowing_input_type(class_name, scope, scope.get(&var_name)?);
        let narrowed =
            Self::narrow_record_union_by_discriminant_value(&current, &key, &literal_ty)?;
        if method == "==" {
            Some((var_name, narrowed))
        } else {
            self.negate_narrowing(
                class_name,
                scope,
                &NarrowSubject::Local(var_name.clone()),
                &narrowed,
            )
            .map(|remaining| (var_name, remaining))
        }
    }

    pub(in crate::inference) fn extract_record_index_local_target(
        node: &Node<'_>,
        scope: &Scope,
    ) -> Option<(String, RecordKey)> {
        let call = node.as_call_node()?;
        if String::from_utf8_lossy(call.name().as_slice()) != "[]" {
            return None;
        }
        let receiver = call.receiver()?;
        let var_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
        let args = call.arguments()?;
        let key_node = args.arguments().iter().next()?;
        let key = Self::record_key_from_node(&key_node)?;
        Some((var_name, key))
    }

    pub(in crate::inference) fn extract_record_key_condition_narrowing(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Type)> {
        let args = call.arguments()?;
        let key_node = args.arguments().iter().next()?;
        if let Some(receiver) = call.receiver()
            && let Some(var_name) = Self::extract_local_var_name_in_scope(&receiver, scope)
            && let Some(key) = Self::record_key_from_node(&key_node)
        {
            let current =
                self.resolve_narrowing_input_type(class_name, scope, scope.get(&var_name)?);
            if let Some(narrowed) = Self::narrow_record_union_by_required_key(&current, &key) {
                return Some((var_name, narrowed));
            }
        }

        let var_name = Self::extract_local_var_name_in_scope(&key_node, scope)?;
        let current_key =
            self.resolve_narrowing_input_type(class_name, scope, scope.get(&var_name)?);
        let receiver = call.receiver()?;
        let receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        let receiver_type = self.resolve_receiver_method_refs(&receiver_type);
        let keys = Self::record_keys_from_closed_type(&receiver_type)?;
        Self::narrow_key_type_to_record_keys(&current_key, &keys)
            .map(|narrowed| (var_name, narrowed))
    }

    fn extract_respond_to_guard(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Vec<String>)> {
        if call.name().as_slice() != b"respond_to?" {
            return None;
        }
        let receiver = call.receiver()?;
        let var_name = Self::respond_to_guard_subject(&receiver)?;
        let args = call.arguments()?;
        if args.arguments().iter().nth(1).is_some() {
            return None;
        }
        let first_arg = args.arguments().iter().next()?;
        let method_names =
            self.static_dispatch_names_from_arg(class_name, &first_arg, parse_result, scope)?;
        Some((var_name, method_names))
    }

    /// A local or a bare self call: both read the same value in the guarded expression.
    pub(in crate::inference) fn respond_to_guard_subject(node: &Node<'_>) -> Option<String> {
        if let Some(name) = Self::extract_local_var_name(node) {
            return Some(name);
        }
        let call = node.as_call_node()?;
        (call.receiver().is_none() && call.arguments().is_none() && call.block().is_none())
            .then(|| String::from_utf8_lossy(call.name().as_slice()).to_string())
    }

    pub(in crate::inference) fn extract_positive_respond_to_guard(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Vec<String>)> {
        let call = if let Node::ParenthesesNode { .. } = predicate {
            let paren = predicate.as_parentheses_node()?;
            let body = paren.body()?;
            let inner = if let Some(statements) = body.as_statements_node() {
                statements.body().iter().last()?
            } else {
                body
            };
            inner.as_call_node()?
        } else {
            predicate.as_call_node()?
        };
        self.extract_respond_to_guard(class_name, &call, parse_result, scope)
    }

    pub(in crate::inference) fn extract_respond_to_condition_narrowing(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(String, Type, Type)> {
        let (var_name, method_names) =
            self.extract_respond_to_guard(class_name, call, parse_result, scope)?;
        let current = self.resolve_narrowing_input_type(class_name, scope, scope.get(&var_name)?);
        let parts: Vec<Type> = match &current {
            Type::Union(parts) => parts.clone(),
            _ => vec![current.clone()],
        };
        let mut then_parts = Vec::with_capacity(parts.len());
        let mut else_parts = Vec::with_capacity(parts.len());
        for part in parts {
            match self.type_responds_to_any_method(&part, &method_names) {
                Some(true) => then_parts.push(part),
                Some(false) => else_parts.push(part),
                None => {
                    then_parts.push(part.clone());
                    else_parts.push(part);
                }
            }
        }
        let branch_type = |mut parts: Vec<Type>| match parts.len() {
            0 => Type::Bot,
            1 => parts.pop().unwrap_or(Type::Bot),
            _ => Type::from_type_vec_preserve_untyped(parts),
        };
        let then_ty = branch_type(then_parts);
        let else_ty = branch_type(else_parts);
        if then_ty == current && else_ty == current {
            return None;
        }
        Some((var_name, then_ty, else_ty))
    }

    fn narrow_record_union_by_required_key(current: &Type, key: &RecordKey) -> Option<Type> {
        let Type::Union(parts) = current else {
            return None;
        };

        let mut matching = Vec::new();
        let mut saw_absent = false;
        for part in parts {
            match Self::record_key_presence(part, key) {
                RecordKeyPresence::Required => matching.push(part.clone()),
                RecordKeyPresence::Absent => saw_absent = true,
                RecordKeyPresence::Unknown => return None,
            }
        }

        if matching.is_empty() || !saw_absent {
            return None;
        }

        Some(Type::from_type_vec_preserve_untyped(matching))
    }

    fn record_keys_from_closed_type(ty: &Type) -> Option<Vec<RecordKey>> {
        match ty {
            Type::Record(fields) => Some(fields.iter().map(|field| field.key.clone()).collect()),
            Type::Union(parts) => {
                let mut keys = Vec::new();
                for part in parts {
                    for key in Self::record_keys_from_closed_type(part)? {
                        if !keys.contains(&key) {
                            keys.push(key);
                        }
                    }
                }
                Some(keys)
            }
            _ => None,
        }
    }

    fn narrow_key_type_to_record_keys(current: &Type, keys: &[RecordKey]) -> Option<Type> {
        match current {
            Type::Union(parts) => {
                let mut narrowed = Vec::new();
                for part in parts {
                    narrowed.push(Self::narrow_key_type_to_record_keys(part, keys)?);
                }
                if narrowed.iter().all(|part| *part == Type::Bot) {
                    return Some(Type::Bot);
                }
                Some(Type::from_type_vec_preserve_untyped(narrowed))
            }
            Type::LiteralSymbol(name) => {
                Some(if keys.contains(&RecordKey::Symbol(name.to_string())) {
                    current.clone()
                } else {
                    Type::Bot
                })
            }
            Type::LiteralString(name) => Some(if keys.contains(&RecordKey::String(name.clone())) {
                current.clone()
            } else {
                Type::Bot
            }),
            Type::Symbol => {
                let values: Vec<Type> = keys
                    .iter()
                    .filter_map(|key| match key {
                        RecordKey::Symbol(name) => Some(Type::LiteralSymbol(Sym::new(name))),
                        RecordKey::String(_) => None,
                    })
                    .collect();
                Some(if values.is_empty() {
                    Type::Bot
                } else {
                    Type::from_type_vec_preserve_untyped(values)
                })
            }
            Type::String => {
                let values: Vec<Type> = keys
                    .iter()
                    .filter_map(|key| match key {
                        RecordKey::String(name) => Some(Type::LiteralString(name.clone())),
                        RecordKey::Symbol(_) => None,
                    })
                    .collect();
                Some(if values.is_empty() {
                    Type::Bot
                } else {
                    Type::from_type_vec_preserve_untyped(values)
                })
            }
            Type::Integer | Type::Float | Type::Bool | Type::True | Type::False | Type::Nil => {
                Some(Type::Bot)
            }
            Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::Singleton(_)
            | Type::Class(_)
            | Type::Generic { .. } => Some(Type::Bot),
            _ => None,
        }
    }

    pub(in crate::inference) fn narrow_record_union_by_discriminant_value(
        current: &Type,
        key: &RecordKey,
        value: &Type,
    ) -> Option<Type> {
        if let Type::Record(fields) = current {
            let field = fields.iter().find(|field| field.key == *key)?;
            if field.optional || Self::record_discriminant_value_may_match(&field.value, value) {
                return None;
            }
            return Some(Type::Bot);
        }

        let Type::Union(parts) = current else {
            return None;
        };

        let mut matching = Vec::new();
        let mut saw_non_matching = false;
        for part in parts {
            match Self::record_discriminant_value(part, key) {
                Some(field_value)
                    if Self::record_discriminant_value_may_match(&field_value, value) =>
                {
                    matching.push(part.clone());
                }
                Some(_) => saw_non_matching = true,
                None => return None,
            }
        }

        if matching.is_empty() || !saw_non_matching {
            return None;
        }

        Some(Type::from_type_vec_preserve_untyped(matching))
    }

    fn record_discriminant_value(ty: &Type, key: &RecordKey) -> Option<Type> {
        let Type::Record(fields) = ty else {
            return None;
        };
        match fields.iter().find(|field| field.key == *key) {
            Some(field) if field.optional => None,
            Some(field) => Some(field.value.clone()),
            None => Some(Type::Nil),
        }
    }

    fn record_discriminant_value_may_match(actual: &Type, expected: &Type) -> bool {
        if actual == expected {
            return true;
        }
        match (actual, expected) {
            (Type::Union(parts), expected) => parts
                .iter()
                .any(|part| Self::record_discriminant_value_may_match(part, expected)),
            (actual, Type::Union(parts)) => parts
                .iter()
                .any(|part| Self::record_discriminant_value_may_match(actual, part)),
            (Type::LiteralInteger(a), Type::LiteralInteger(b)) => a == b,
            (Type::LiteralFloat(a), Type::LiteralFloat(b)) => a == b,
            (Type::LiteralString(a), Type::LiteralString(b)) => a == b,
            (Type::LiteralSymbol(a), Type::LiteralSymbol(b)) => a == b,
            (Type::LiteralInteger(_), Type::LiteralFloat(_))
            | (Type::LiteralFloat(_), Type::LiteralInteger(_)) => true,
            (Type::True, Type::False) | (Type::False, Type::True) => false,
            _ => match (
                Self::record_discriminant_type_family(actual),
                Self::record_discriminant_type_family(expected),
            ) {
                (Some(actual_family), Some(expected_family)) => actual_family == expected_family,
                _ => true,
            },
        }
    }

    fn record_discriminant_type_family(ty: &Type) -> Option<u8> {
        match ty {
            Type::LiteralInteger(_) | Type::Integer | Type::LiteralFloat(_) | Type::Float => {
                Some(0)
            }
            Type::LiteralString(_) | Type::String => Some(2),
            Type::LiteralSymbol(_) | Type::Symbol => Some(3),
            Type::True | Type::False | Type::Bool => Some(4),
            Type::Nil => Some(5),
            _ => None,
        }
    }

    fn record_key_presence(ty: &Type, key: &RecordKey) -> RecordKeyPresence {
        match ty {
            Type::Record(fields) => fields
                .iter()
                .find(|field| field.key == *key)
                .map(|field| {
                    if field.optional {
                        RecordKeyPresence::Unknown
                    } else {
                        RecordKeyPresence::Required
                    }
                })
                .unwrap_or(RecordKeyPresence::Absent),
            _ => RecordKeyPresence::Unknown,
        }
    }

    pub(in crate::inference) fn call_has_no_arguments(call: &ruby_prism::CallNode<'_>) -> bool {
        call.arguments()
            .is_none_or(|arguments| arguments.arguments().iter().next().is_none())
    }
}
