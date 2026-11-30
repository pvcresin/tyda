//! Splitting a subject type by the patterns that match it.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn partition_case_pattern(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<(Option<Type>, Option<Type>)> {
        match pattern {
            Node::CapturePatternNode { .. } => {
                let capture = pattern.as_capture_pattern_node()?;
                self.partition_case_pattern(class_name, &capture.value(), subject_type, scope)
            }
            Node::AlternationPatternNode { .. } => {
                let alternation = pattern.as_alternation_pattern_node()?;
                let (left_matched, left_unmatched) = self.partition_case_pattern(
                    class_name,
                    &alternation.left(),
                    subject_type,
                    scope,
                )?;
                // The right side only sees what the left side left unmatched.
                let (right_matched, unmatched) = match left_unmatched {
                    Some(rest) => self.partition_case_pattern(
                        class_name,
                        &alternation.right(),
                        Some(&rest),
                        scope,
                    )?,
                    None => (None, None),
                };
                let matched = match (left_matched, right_matched) {
                    (Some(left), Some(right)) => Some(Type::from_type_vec(vec![left, right])),
                    (left, right) => left.or(right),
                };
                Some((matched, unmatched))
            }
            Node::ArrayPatternNode { .. } => {
                self.partition_array_pattern(class_name, pattern, subject_type, scope)
            }
            Node::FindPatternNode { .. } => {
                self.partition_find_pattern(class_name, pattern, subject_type, scope)
            }
            Node::HashPatternNode { .. } => {
                self.partition_hash_pattern(class_name, pattern, subject_type, scope)
            }
            _ => self
                .partition_literal_value_pattern(pattern, subject_type)
                .or_else(|| {
                    self.partition_class_constant_pattern(class_name, pattern, subject_type, scope)
                }),
        }
    }

    fn partition_array_pattern(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<(Option<Type>, Option<Type>)> {
        let array = pattern.as_array_pattern_node()?;
        let subject_type = subject_type?;
        let mut matched_types = Vec::new();
        let mut unmatched_types = Vec::new();

        let mut pending = if let Some(constant) = array.constant() {
            let (matched, unmatched) = self.partition_class_constant_pattern(
                class_name,
                &constant,
                Some(subject_type),
                scope,
            )?;
            if let Some(unmatched) = unmatched {
                unmatched_types.push(unmatched);
            }
            let Some(matched) = matched else {
                return Some((None, Some(Type::from_type_vec(unmatched_types))));
            };
            match matched {
                Type::Union(parts) => parts,
                other => vec![other],
            }
        } else {
            match subject_type {
                Type::Union(parts) => parts.clone(),
                other => vec![other.clone()],
            }
        };

        let requireds: Vec<_> = array.requireds().iter().collect();
        let posts: Vec<_> = array.posts().iter().collect();
        let minimum_length = requireds.len().checked_add(posts.len())?;
        while let Some(subject) = pending.pop() {
            match subject {
                Type::Tuple(elements) => {
                    let shape_matches = if array.rest().is_some() {
                        elements.len() >= minimum_length
                    } else {
                        elements.len() == minimum_length
                    };
                    if !shape_matches {
                        unmatched_types.push(Type::Tuple(elements));
                        continue;
                    }

                    let patterns = requireds
                        .iter()
                        .enumerate()
                        .map(|(index, pattern)| (pattern, index))
                        .chain(posts.iter().enumerate().map(|(index, pattern)| {
                            (pattern, elements.len() - posts.len() + index)
                        }));
                    let mut may_fail = false;
                    let mut impossible = false;
                    for (element_pattern, index) in patterns {
                        let Some((matched, unmatched)) = self.partition_case_pattern(
                            class_name,
                            element_pattern,
                            Some(&elements[index]),
                            scope,
                        ) else {
                            continue;
                        };
                        if matched.is_none() {
                            impossible = true;
                            break;
                        }
                        may_fail |= unmatched.is_some();
                    }
                    if impossible {
                        unmatched_types.push(Type::Tuple(elements));
                    } else {
                        matched_types.push(Type::Tuple(elements.clone()));
                        if may_fail {
                            unmatched_types.push(Type::Tuple(elements));
                        }
                    }
                }
                Type::Array(element_type) => {
                    let patterns = requireds.iter().chain(posts.iter());
                    let mut impossible = false;
                    if let Some(element_type) = &element_type {
                        for element_pattern in patterns {
                            if self
                                .partition_case_pattern(
                                    class_name,
                                    element_pattern,
                                    Some(element_type),
                                    scope,
                                )
                                .is_some_and(|(matched, _)| matched.is_none())
                            {
                                impossible = true;
                                break;
                            }
                        }
                    }
                    if impossible {
                        unmatched_types.push(Type::Array(element_type));
                    } else {
                        let subject = Type::Array(element_type);
                        matched_types.push(subject.clone());
                        unmatched_types.push(subject);
                    }
                }
                _ => return None,
            }
        }

        Some((
            (!matched_types.is_empty()).then(|| Type::from_type_vec(matched_types)),
            (!unmatched_types.is_empty()).then(|| Type::from_type_vec(unmatched_types)),
        ))
    }

    fn partition_find_pattern(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<(Option<Type>, Option<Type>)> {
        let find = pattern.as_find_pattern_node()?;
        let subject_type = subject_type?;
        let mut unmatched_types = Vec::new();
        let mut pending = if let Some(constant) = find.constant() {
            let (matched, unmatched) = self.partition_class_constant_pattern(
                class_name,
                &constant,
                Some(subject_type),
                scope,
            )?;
            if let Some(unmatched) = unmatched {
                unmatched_types.push(unmatched);
            }
            let Some(matched) = matched else {
                return Some((None, Some(Type::from_type_vec(unmatched_types))));
            };
            match matched {
                Type::Union(parts) => parts,
                other => vec![other],
            }
        } else {
            match subject_type {
                Type::Union(parts) => parts.clone(),
                other => vec![other.clone()],
            }
        };

        let requireds: Vec<_> = find.requireds().iter().collect();
        let mut matched_types = Vec::new();
        while let Some(subject) = pending.pop() {
            let possible = match &subject {
                Type::Array(Some(element_type)) => requireds.iter().all(|required| {
                    self.partition_case_pattern(class_name, required, Some(element_type), scope)
                        .is_none_or(|(matched, _)| matched.is_some())
                }),
                Type::Array(None) => true,
                Type::Tuple(elements) if elements.len() >= requireds.len() => {
                    (0..=elements.len() - requireds.len()).any(|start| {
                        requireds.iter().enumerate().all(|(index, required)| {
                            self.partition_case_pattern(
                                class_name,
                                required,
                                Some(&elements[start + index]),
                                scope,
                            )
                            .is_none_or(|(matched, _)| matched.is_some())
                        })
                    })
                }
                Type::Tuple(_) => false,
                _ => return None,
            };
            if possible {
                matched_types.push(subject.clone());
                unmatched_types.push(subject);
            } else {
                unmatched_types.push(subject);
            }
        }

        Some((
            (!matched_types.is_empty()).then(|| Type::from_type_vec(matched_types)),
            (!unmatched_types.is_empty()).then(|| Type::from_type_vec(unmatched_types)),
        ))
    }

    fn partition_hash_pattern(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<(Option<Type>, Option<Type>)> {
        let hash = pattern.as_hash_pattern_node()?;
        if hash.rest().is_some() {
            return None;
        }

        let mut constraints = Vec::new();
        for element in hash.elements().iter() {
            let assoc = element.as_assoc_node()?;
            let key = Self::pattern_record_key_from_node(&assoc.key())?;
            if constraints.iter().any(|(seen, _)| seen == &key) {
                return None;
            }
            constraints.push((key, assoc.value()));
        }
        if constraints.is_empty() {
            return None;
        }

        let subject_type = subject_type?;
        let mut unmatched_records = Vec::new();
        let branches = if let Some(constant) = hash.constant() {
            let (matched, unmatched) = self.partition_class_constant_pattern(
                class_name,
                &constant,
                Some(subject_type),
                scope,
            )?;
            if let Some(unmatched) = unmatched {
                unmatched_records.push(unmatched);
            }
            let Some(matched) = matched else {
                return Some((None, Some(Type::from_type_vec(unmatched_records))));
            };
            match matched {
                Type::Union(parts) => parts,
                other => vec![other],
            }
        } else {
            match subject_type {
                record @ Type::Record(_) => vec![record.clone()],
                Type::Union(parts) if parts.iter().all(|part| matches!(part, Type::Record(_))) => {
                    parts.clone()
                }
                _ => return None,
            }
        };
        if branches.is_empty() {
            return None;
        }

        let mut matched_records = Vec::new();
        for branch in branches {
            let Type::Record(mut matched_fields) = branch else {
                return None;
            };
            let mut branch_matches = true;
            for (key, value_pattern) in &constraints {
                let Some(field_index) = matched_fields.iter().position(|field| field.key == *key)
                else {
                    unmatched_records.push(Type::Record(matched_fields.clone()));
                    branch_matches = false;
                    break;
                };
                if matched_fields[field_index].optional {
                    return None;
                }

                let field_type = matched_fields[field_index].value.clone();
                let (matched_value, unmatched_value) = self.partition_case_pattern(
                    class_name,
                    value_pattern,
                    Some(&field_type),
                    scope,
                )?;
                if let Some(unmatched_value) = unmatched_value {
                    let mut unmatched_fields = matched_fields.clone();
                    unmatched_fields[field_index].value = unmatched_value;
                    unmatched_records.push(Type::Record(unmatched_fields));
                }
                if let Some(matched_value) = matched_value {
                    matched_fields[field_index].value = matched_value;
                } else {
                    branch_matches = false;
                    break;
                }
            }
            if branch_matches {
                matched_records.push(Type::Record(matched_fields));
            }
        }

        Some((
            (!matched_records.is_empty()).then(|| Type::from_type_vec(matched_records)),
            (!unmatched_records.is_empty()).then(|| Type::from_type_vec(unmatched_records)),
        ))
    }

    pub(in crate::inference) fn pattern_class_target_name(
        &mut self,
        class_context: &str,
        target_path: &str,
        scope: &Scope,
    ) -> Option<String> {
        let Type::Singleton(target_class) =
            self.resolve_constant_type_in_scope(target_path, class_context)
        else {
            return None;
        };
        let target_class = target_class.to_string();
        self.ensure_class_available(&target_class);
        let target_data = self.registry.class_data_for(&target_class)?;
        if target_data.is_module
            || !target_data.has_type_substance()
            || !self.uses_standard_class_case_equality_in_scope(&target_class, scope)
        {
            return None;
        }
        Some(target_class)
    }

    fn partition_class_constant_pattern(
        &mut self,
        class_name: &str,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
        scope: &Scope,
    ) -> Option<(Option<Type>, Option<Type>)> {
        let subject_type = subject_type?;
        if !Self::is_closed_case_subject_type(subject_type) {
            return None;
        }
        let target_path = match pattern {
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                String::from_utf8_lossy(pattern.location().as_slice()).to_string()
            }
            _ => return None,
        };
        let target_class = self.pattern_class_target_name(class_name, &target_path, scope)?;

        let mut pending = match subject_type {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let mut matched_types = Vec::new();
        let mut unmatched_types = Vec::new();
        while let Some(subject) = pending.pop() {
            let subject_class = self.type_to_class_name(&subject)?;
            self.ensure_class_available(&subject_class);
            let subject_data = self.registry.class_data_for(&subject_class)?;
            if subject_data.is_module {
                return None;
            }

            if self.class_is_or_subclass_of_target(
                &subject_class,
                &target_class,
                &mut HashSet::new(),
            ) {
                matched_types.push(subject);
            } else if self.class_is_or_subclass_of_target(
                &target_class,
                &subject_class,
                &mut HashSet::new(),
            ) {
                // A base class may include instances that do not match this subclass pattern.
                return None;
            } else {
                unmatched_types.push(subject);
            }
        }

        let matched_type = (!matched_types.is_empty()).then(|| Type::from_type_vec(matched_types));
        let unmatched_type =
            (!unmatched_types.is_empty()).then(|| Type::from_type_vec(unmatched_types));
        Some((matched_type, unmatched_type))
    }

    fn partition_literal_value_pattern(
        &mut self,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
    ) -> Option<(Option<Type>, Option<Type>)> {
        let subject_type = subject_type?;
        let (pattern_type, class_name) = match pattern {
            Node::NilNode { .. } => (Some(Type::Nil), "NilClass"),
            Node::FalseNode { .. } => (Some(Type::False), "FalseClass"),
            Node::TrueNode { .. } => (Some(Type::True), "TrueClass"),
            Node::StringNode { .. } => (None, "String"),
            Node::InterpolatedStringNode { .. } => (None, "String"),
            Node::SymbolNode { .. } => (
                Some(Self::literal_singleton_type_from_node(pattern)?),
                "Symbol",
            ),
            Node::IntegerNode { .. } => (
                Some(Self::literal_singleton_type_from_node(pattern)?),
                "Integer",
            ),
            Node::FloatNode { .. } => (
                Some(Self::literal_singleton_type_from_node(pattern)?),
                "Float",
            ),
            Node::RationalNode { .. } => (Some(Type::Class(Sym::new("Rational"))), "Rational"),
            Node::ImaginaryNode { .. } => (Some(Type::Class(Sym::new("Complex"))), "Complex"),
            _ => return None,
        };
        if !self.uses_standard_literal_value_equality(class_name) {
            return None;
        }

        if matches!(class_name, "String" | "Symbol") {
            let pattern_symbol = pattern_type;
            let mut pending = vec![subject_type.clone()];
            let mut matched_types = Vec::new();
            let mut unmatched_types = Vec::new();
            while let Some(subject) = pending.pop() {
                match subject {
                    Type::Union(parts) => pending.extend(parts),
                    Type::Bot => {}
                    Type::Symbol | Type::LiteralSymbol(_) if class_name == "String" => {
                        unmatched_types.push(subject);
                    }
                    Type::String | Type::LiteralString(_) if class_name == "Symbol" => {
                        unmatched_types.push(subject);
                    }
                    Type::LiteralSymbol(value) if class_name == "Symbol" => {
                        let Some(Type::LiteralSymbol(target)) = &pattern_symbol else {
                            return None;
                        };
                        if value == *target {
                            matched_types.push(Type::LiteralSymbol(value));
                        } else {
                            unmatched_types.push(Type::LiteralSymbol(value));
                        }
                    }
                    _ => return None,
                }
            }
            let matched_type =
                (!matched_types.is_empty()).then(|| Type::from_type_vec(matched_types));
            let unmatched_type =
                (!unmatched_types.is_empty()).then(|| Type::from_type_vec(unmatched_types));
            return Some((matched_type, unmatched_type));
        }

        let pattern_type = pattern_type?;
        let numeric_pattern = matches!(class_name, "Integer" | "Float" | "Rational" | "Complex");
        let pattern_is_non_real = Self::imaginary_literal_is_non_zero(pattern);

        let mut pending = vec![subject_type.clone()];
        let mut matched_types = Vec::new();
        let mut unmatched_types = Vec::new();
        while let Some(subject) = pending.pop() {
            match subject {
                Type::Union(parts) => pending.extend(parts),
                Type::Bot => {}
                Type::Nil | Type::False | Type::True => {
                    if subject == pattern_type {
                        matched_types.push(subject);
                    } else {
                        unmatched_types.push(subject);
                    }
                }
                Type::Bool => match pattern_type {
                    Type::False => {
                        matched_types.push(Type::False);
                        unmatched_types.push(Type::True);
                    }
                    Type::True => {
                        matched_types.push(Type::True);
                        unmatched_types.push(Type::False);
                    }
                    _ => unmatched_types.push(Type::Bool),
                },
                // Numeric equality crosses classes: `1.0 === 1` and `1r === 1` are true.
                subject if numeric_pattern && Self::is_numeric_value_type(&subject) => {
                    let subject_is_real =
                        !matches!(&subject, Type::Class(name) if name.as_str() == "Complex");
                    let equality = if pattern_is_non_real && subject_is_real {
                        Some(false)
                    } else {
                        Self::numeric_value_equality(&pattern_type, &subject)
                    };
                    if equality != Some(false) {
                        matched_types.push(subject.clone());
                    }
                    if equality != Some(true) {
                        unmatched_types.push(subject);
                    }
                }
                Type::Class(ref name) | Type::Generic { base: ref name, .. }
                    if numeric_pattern
                        && self.class_is_or_subclass_of_target(
                            name.as_str(),
                            "Numeric",
                            &mut HashSet::new(),
                        ) =>
                {
                    matched_types.push(subject.clone());
                    unmatched_types.push(subject);
                }
                Type::String
                | Type::Symbol
                | Type::Integer
                | Type::Float
                | Type::LiteralString(_)
                | Type::LiteralSymbol(_)
                | Type::LiteralInteger(_)
                | Type::LiteralFloat(_)
                | Type::Array(_)
                | Type::Hash(_, _)
                | Type::Record(_)
                | Type::Tuple(_)
                | Type::Proc { .. }
                | Type::Singleton(_) => unmatched_types.push(subject),
                Type::Class(name)
                    if !matches!(
                        name.as_str(),
                        "Object" | "BasicObject" | "NilClass" | "TrueClass" | "FalseClass"
                    ) =>
                {
                    unmatched_types.push(Type::Class(name));
                }
                Type::Generic { base, args }
                    if !matches!(
                        base.as_str(),
                        "Object" | "BasicObject" | "NilClass" | "TrueClass" | "FalseClass"
                    ) =>
                {
                    unmatched_types.push(Type::Generic { base, args });
                }
                _ => {
                    matched_types.push(pattern_type.clone());
                    unmatched_types.push(subject);
                }
            }
        }

        let matched_type = if matched_types.is_empty() {
            None
        } else {
            Some(Type::from_type_vec(matched_types))
        };
        let unmatched_type = if unmatched_types.is_empty() {
            None
        } else {
            Some(Type::from_type_vec(unmatched_types))
        };
        Some((matched_type, unmatched_type))
    }

    pub(in crate::inference) fn is_irrefutable_variable_pattern(pattern: &Node<'_>) -> bool {
        matches!(pattern, Node::LocalVariableTargetNode { .. })
    }

    fn imaginary_literal_is_non_zero(node: &Node<'_>) -> bool {
        if !matches!(node, Node::ImaginaryNode { .. }) {
            return false;
        }
        let source = String::from_utf8_lossy(node.location().as_slice()).replace('_', "");
        let coefficient = source.trim_end_matches('i').trim_end_matches('r');
        coefficient
            .parse::<f64>()
            .is_ok_and(|value| value.is_finite() && value != 0.0)
    }

    /// The exact value of an unguarded numeric literal arm, as an Integer or Float literal type.
    pub(in crate::inference) fn numeric_literal_arm_value(node: &Node<'_>) -> Option<Type> {
        match node {
            Node::IntegerNode { .. } | Node::FloatNode { .. } => {
                Self::literal_singleton_type_from_node(node)
            }
            Node::RationalNode { .. } => {
                let source = String::from_utf8_lossy(node.location().as_slice()).replace('_', "");
                let value = source.strip_suffix('r')?.parse::<i64>().ok()?;
                Some(Type::LiteralInteger(value))
            }
            _ => None,
        }
    }

    /// Built-in numeric equality is exact, so a subject that failed `in 1` also fails `in 1.0`.
    pub(in crate::inference) fn numeric_literal_arm_already_rejected(
        pattern: &Node<'_>,
        remaining_subject_type: Option<&Type>,
        rejected: &[Type],
    ) -> bool {
        let Some(subject) = remaining_subject_type else {
            return false;
        };
        let subject_is_numeric = match subject {
            Type::Union(parts) => parts.iter().all(Self::is_numeric_value_type),
            single => Self::is_numeric_value_type(single),
        };
        subject_is_numeric
            && Self::numeric_literal_arm_value(pattern).is_some_and(|value| {
                rejected
                    .iter()
                    .any(|seen| Self::numeric_value_equality(&value, seen) == Some(true))
            })
    }

    pub(in crate::inference) fn uses_standard_literal_value_equality(
        &mut self,
        class_name: &str,
    ) -> bool {
        if ["===", "=="].into_iter().any(|method_name| {
            self.external_method_call_has_user_source_definition(class_name, method_name, false)
        }) {
            return false;
        }
        self.ensure_class_available(class_name);
        self.ensure_class_available("Object");
        for method_name in ["===", "=="] {
            let owner = self
                .registry
                .resolve_method_call_owners(class_name, method_name, false)
                .into_iter()
                .next();
            let numeric_case_equality_alias =
                matches!(class_name, "Integer" | "Float" | "Rational" | "Complex")
                    && method_name == "==="
                    && matches!(owner.as_ref(), Some((owner, false)) if owner == "Kernel");
            if !matches!(
                owner.as_ref(),
                Some((owner, false))
                    if owner == class_name || owner == "Object" || owner == "BasicObject"
            ) && !numeric_case_equality_alias
            {
                return false;
            }
            let Some((owner, _)) = owner else {
                return false;
            };
            let data_is_not_standard = self.registry.class_data_for(&owner).is_none_or(|data| {
                data.user_defined || (data.is_module && !numeric_case_equality_alias)
            });
            if data_is_not_standard
                || self
                    .registry
                    .lookup_method_def(&owner, method_name, false)
                    .is_none_or(|method| !method.origin.is_rbs_file_source())
            {
                return false;
            }
        }
        true
    }
}
