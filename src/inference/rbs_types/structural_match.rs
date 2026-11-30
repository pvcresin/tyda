//! Structural matching of values against RBS types.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn rbs_type_structurally_matches(
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
    ) -> bool {
        let mut cache = HashMap::new();
        Self::rbs_type_structurally_matches_cached(rbs_type, actual_type, &mut cache)
    }

    pub(in crate::inference) fn rbs_type_structurally_matches_cached(
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if matches!(actual_type, Type::Bot) {
            return true;
        }
        let key = (
            rbs_type as *const rbs_ir::RbsType as usize,
            actual_type.clone(),
        );
        if let Some(cached) = cache.get(&key) {
            return *cached;
        }

        let result = if let Type::Union(parts) = actual_type {
            parts
                .iter()
                .all(|part| Self::rbs_type_structurally_matches_cached(rbs_type, part, cache))
        } else {
            match rbs_type {
                rbs_ir::RbsType::Integer => {
                    matches!(actual_type, Type::Integer | Type::LiteralInteger(_))
                }
                rbs_ir::RbsType::Float => {
                    matches!(actual_type, Type::Float | Type::LiteralFloat(_))
                }
                rbs_ir::RbsType::String => {
                    matches!(actual_type, Type::String | Type::LiteralString(_))
                }
                rbs_ir::RbsType::Symbol => {
                    matches!(actual_type, Type::Symbol | Type::LiteralSymbol(_))
                }
                rbs_ir::RbsType::Bool => {
                    matches!(actual_type, Type::Bool | Type::True | Type::False)
                }
                rbs_ir::RbsType::Nil => matches!(actual_type, Type::Nil),
                rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top => true,
                rbs_ir::RbsType::Bottom => false,
                rbs_ir::RbsType::SelfType
                | rbs_ir::RbsType::InstanceType
                | rbs_ir::RbsType::ClassType
                | rbs_ir::RbsType::Void => false,
                rbs_ir::RbsType::Alias(name, args) => {
                    let bare = name.trim_scope_prefix();
                    match bare {
                        "int" | "Integer" => {
                            matches!(actual_type, Type::Integer | Type::LiteralInteger(_))
                        }
                        "float" | "Float" => {
                            matches!(actual_type, Type::Float | Type::LiteralFloat(_))
                        }
                        "string" | "String" => {
                            matches!(actual_type, Type::String | Type::LiteralString(_))
                        }
                        "bool" => matches!(actual_type, Type::Bool | Type::True | Type::False),
                        "boolish" => true,
                        "real" => {
                            matches!(
                                actual_type,
                                Type::Integer
                                    | Type::LiteralInteger(_)
                                    | Type::Float
                                    | Type::LiteralFloat(_)
                            ) || matches!(actual_type, Type::Class(name) if name == "Rational")
                        }
                        "range" if args.len() == 1 => Self::range_type_arg(actual_type)
                            .is_some_and(|elem_type| {
                                Self::rbs_type_structurally_matches_cached(
                                    &args[0], &elem_type, cache,
                                )
                            }),
                        "range" => Self::nominal_base_name(actual_type) == Some("Range"),
                        "path" => {
                            matches!(actual_type, Type::String | Type::LiteralString(_))
                                || matches!(actual_type, Type::Class(name) if name == "Pathname")
                        }
                        "encoding" => {
                            matches!(actual_type, Type::String | Type::LiteralString(_))
                                || matches!(actual_type, Type::Class(name) if name == "Encoding")
                        }
                        "interned" => matches!(
                            actual_type,
                            Type::Symbol
                                | Type::LiteralSymbol(_)
                                | Type::String
                                | Type::LiteralString(_)
                        ),
                        "io" => {
                            matches!(actual_type, Type::Class(name) if Self::class_type_base_name(name) == "IO")
                        }
                        "array" if args.len() == 1 => {
                            Self::rbs_array_type_matches(&args[0], actual_type, cache)
                        }
                        "hash" if args.len() == 2 => {
                            Self::rbs_hash_type_matches(&args[0], &args[1], actual_type, cache)
                        }
                        "capture" | "MatchData::capture" => matches!(
                            actual_type,
                            Type::Integer
                                | Type::LiteralInteger(_)
                                | Type::String
                                | Type::LiteralString(_)
                                | Type::Symbol
                                | Type::LiteralSymbol(_)
                        ),
                        "_Each" => Self::rbs_each_alias_type_matches(rbs_type, actual_type, cache),
                        _ => false,
                    }
                }
                rbs_ir::RbsType::Class(name, args) => {
                    let bare = name.strip_prefix("::").unwrap_or(name);
                    match bare {
                        "Array" if args.len() == 1 => {
                            Self::rbs_array_type_matches(&args[0], actual_type, cache)
                        }
                        "Array" => matches!(actual_type, Type::Array(_) | Type::Tuple(_)),
                        "Hash" if args.len() == 2 => {
                            Self::rbs_hash_type_matches(&args[0], &args[1], actual_type, cache)
                        }
                        "Hash" => matches!(actual_type, Type::Hash(_, _) | Type::Record(_)),
                        "Integer" | "int" => {
                            matches!(actual_type, Type::Integer | Type::LiteralInteger(_))
                        }
                        "Float" => matches!(actual_type, Type::Float | Type::LiteralFloat(_)),
                        "String" => matches!(actual_type, Type::String | Type::LiteralString(_)),
                        "Symbol" => matches!(actual_type, Type::Symbol | Type::LiteralSymbol(_)),
                        "Numeric" => Self::rbs_numeric_type_matches(actual_type),
                        _ if args.is_empty() => Self::rbs_core_class_type_matches(
                            bare,
                            actual_type,
                        )
                        .unwrap_or_else(|| {
                            Self::rbs_named_class_type_matches(bare, args, actual_type, cache)
                        }),
                        _ => Self::rbs_named_class_type_matches(bare, args, actual_type, cache),
                    }
                }
                rbs_ir::RbsType::Singleton(name) => {
                    matches!(actual_type, Type::Singleton(actual) if actual == name)
                }
                rbs_ir::RbsType::Literal(value) => {
                    Self::rbs_literal_type_matches(value, actual_type)
                }
                rbs_ir::RbsType::Union(variants) => variants.iter().any(|variant| {
                    Self::rbs_type_structurally_matches_cached(variant, actual_type, cache)
                }),
                rbs_ir::RbsType::Intersection(parts) => parts.iter().all(|part| {
                    Self::rbs_type_structurally_matches_cached(part, actual_type, cache)
                }),
                rbs_ir::RbsType::Optional(inner) => {
                    matches!(actual_type, Type::Nil)
                        || Self::rbs_type_structurally_matches_cached(inner, actual_type, cache)
                }
                rbs_ir::RbsType::Tuple(elems) => match actual_type {
                    Type::Tuple(actual_elems) if actual_elems.len() == elems.len() => {
                        elems.iter().zip(actual_elems.iter()).all(|(rbs, actual)| {
                            Self::rbs_type_structurally_matches_cached(rbs, actual, cache)
                        })
                    }
                    _ => false,
                },
                rbs_ir::RbsType::Record(fields) => {
                    Self::rbs_record_type_matches(fields, actual_type, cache)
                }
                rbs_ir::RbsType::Proc(method_type) => {
                    Self::rbs_proc_type_matches(method_type, actual_type, cache)
                }
                rbs_ir::RbsType::Variable(_) => true,
            }
        };

        cache.insert(key, result);
        result
    }

    fn rbs_proc_type_matches(
        method_type: &rbs_ir::MethodType,
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        let Type::Proc(proc_type) = actual_type else {
            return false;
        };
        let return_type = &proc_type.return_type;

        let ft = &method_type.function_type;
        if !Self::rbs_function_type_accepts_positional_arg_count(ft, proc_type.param_count()) {
            return false;
        }
        matches!(
            ft.return_type,
            rbs_ir::RbsType::Void | rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top
        ) || {
            let expected_return = Self::rbs_proc_effective_return_type(method_type);
            Self::rbs_type_structurally_matches_cached(&expected_return, return_type, cache)
        }
    }

    pub(in crate::inference) fn rbs_array_type_matches(
        elem_type: &rbs_ir::RbsType,
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        match actual_type {
            Type::Array(Some(inner)) => {
                Self::rbs_type_structurally_matches_cached(elem_type, inner, cache)
            }
            Type::Tuple(elems) => elems
                .iter()
                .all(|elem| Self::rbs_type_structurally_matches_cached(elem_type, elem, cache)),
            Type::Array(None) => false,
            _ => false,
        }
    }

    pub(in crate::inference) fn rbs_hash_type_matches(
        key_type: &rbs_ir::RbsType,
        value_type: &rbs_ir::RbsType,
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        match actual_type {
            Type::Hash(Some(actual_key), Some(actual_value)) => {
                Self::rbs_type_structurally_matches_cached(key_type, actual_key, cache)
                    && Self::rbs_type_structurally_matches_cached(value_type, actual_value, cache)
            }
            Type::Record(fields) => fields.iter().all(|field| {
                let key = Self::record_key_type(&field.key);
                Self::rbs_type_structurally_matches_cached(key_type, &key, cache)
                    && Self::rbs_type_structurally_matches_cached(value_type, &field.value, cache)
            }),
            _ => false,
        }
    }

    fn rbs_record_type_matches(
        fields: &[rbs_ir::RbsRecordField],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        let Type::Record(actual_fields) = actual_type else {
            return false;
        };
        fields.iter().all(|rbs_field| {
            match actual_fields
                .iter()
                .find(|field| Self::rbs_record_key_matches(&rbs_field.key, &field.key))
            {
                Some(field) => {
                    (!rbs_field.required || !field.optional)
                        && Self::rbs_type_structurally_matches_cached(
                            &rbs_field.type_,
                            &field.value,
                            cache,
                        )
                }
                None => !rbs_field.required,
            }
        })
    }

    pub(in crate::inference) fn rbs_record_key_matches(
        rbs_key: &rbs_ir::RbsRecordKey,
        actual_key: &RecordKey,
    ) -> bool {
        match (rbs_key, actual_key) {
            (rbs_ir::RbsRecordKey::Symbol(expected), RecordKey::Symbol(actual)) => {
                expected.as_ref() == actual.as_str()
            }
            (rbs_ir::RbsRecordKey::String(expected), RecordKey::String(actual)) => {
                expected.as_ref() == actual.as_str()
            }
            _ => false,
        }
    }

    fn rbs_named_class_type_matches(
        bare: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if let Some(result) =
            Self::rbs_builtin_interface_type_matches(bare, args, actual_type, cache)
        {
            return result;
        }
        if args.is_empty()
            && let Some(result) = Self::rbs_core_class_type_matches(bare, actual_type)
        {
            return result;
        }
        if Self::instance_base_name(actual_type) != Some(bare) {
            return false;
        }
        if args.is_empty() {
            return true;
        }
        let actual_args = Self::extract_type_args(actual_type);
        args.len() == actual_args.len()
            && args
                .iter()
                .zip(actual_args.iter())
                .all(|(rbs, actual)| Self::rbs_type_structurally_matches_cached(rbs, actual, cache))
    }

    fn rbs_numeric_type_matches(actual_type: &Type) -> bool {
        matches!(
            actual_type,
            Type::Integer | Type::LiteralInteger(_) | Type::Float | Type::LiteralFloat(_)
        ) || matches!(actual_type, Type::Class(name) if matches!(name.as_str(), "Rational" | "Complex"))
    }

    pub(in crate::inference) fn rbs_core_class_type_matches(
        bare: &str,
        actual_type: &Type,
    ) -> Option<bool> {
        let result = match bare {
            "BasicObject" | "Object" => !matches!(actual_type, Type::Void | Type::Bot | Type::Todo),
            "NilClass" => matches!(actual_type, Type::Nil),
            "TrueClass" => matches!(actual_type, Type::True),
            "FalseClass" => matches!(actual_type, Type::False),
            "Class" => {
                matches!(actual_type, Type::Singleton(_))
                    || matches!(actual_type, Type::Class(name) if Self::class_type_base_name(name) == "Class")
            }
            "Module" => {
                matches!(actual_type, Type::Singleton(_))
                    || matches!(actual_type, Type::Class(name) if matches!(Self::class_type_base_name(name), "Class" | "Module"))
            }
            "Proc" => {
                matches!(actual_type, Type::Proc { .. })
                    || matches!(actual_type, Type::Class(name) if Self::class_type_base_name(name) == "Proc")
            }
            _ => return None,
        };
        Some(result)
    }

    pub(in crate::inference) fn rbs_builtin_interface_type_matches(
        bare: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> Option<bool> {
        let interface_name = bare.rsplit_once("::").map_or(bare, |(_, name)| name);
        let result = match interface_name {
            "_ToI" | "_ToInt" => {
                matches!(
                    actual_type,
                    Type::Integer
                        | Type::LiteralInteger(_)
                        | Type::Float
                        | Type::LiteralFloat(_)
                        | Type::String
                        | Type::LiteralString(_)
                ) || matches!(actual_type, Type::Class(name) if matches!(name.as_str(), "Rational" | "Complex"))
            }
            "_ToF" => {
                matches!(
                    actual_type,
                    Type::Integer
                        | Type::LiteralInteger(_)
                        | Type::Float
                        | Type::LiteralFloat(_)
                        | Type::String
                        | Type::LiteralString(_)
                ) || matches!(actual_type, Type::Class(name) if name == "Rational")
            }
            "_ToS" | "_ToStr" => !matches!(actual_type, Type::Untyped | Type::Todo | Type::Bot),
            "_ToSym" => matches!(
                actual_type,
                Type::Symbol | Type::LiteralSymbol(_) | Type::String | Type::LiteralString(_)
            ),
            "_ToPath" => {
                matches!(actual_type, Type::String | Type::LiteralString(_))
                    || matches!(actual_type, Type::Class(name) if name == "Pathname")
            }
            "_ToIO" => {
                matches!(actual_type, Type::Class(name) if Self::class_type_base_name(name) == "IO")
            }
            "_ToR" => {
                matches!(
                    actual_type,
                    Type::Integer
                        | Type::LiteralInteger(_)
                        | Type::Float
                        | Type::LiteralFloat(_)
                        | Type::String
                        | Type::LiteralString(_)
                ) || matches!(actual_type, Type::Class(name) if name == "Rational")
            }
            "_ToC" => {
                matches!(
                    actual_type,
                    Type::Integer
                        | Type::LiteralInteger(_)
                        | Type::Float
                        | Type::LiteralFloat(_)
                        | Type::String
                        | Type::LiteralString(_)
                ) || matches!(actual_type, Type::Class(name) if matches!(name.as_str(), "Rational" | "Complex"))
            }
            "_Each" => Self::rbs_each_interface_type_matches(args, actual_type, cache),
            "_EachEntry" => Self::rbs_each_entry_interface_type_matches(args, actual_type, cache),
            "_Rand" => matches!(actual_type, Type::Class(name) if name == "Random"),
            "_ToA" | "_ToAry" => {
                if args.len() == 1 {
                    Self::rbs_array_type_matches(&args[0], actual_type, cache)
                } else {
                    matches!(actual_type, Type::Array(_) | Type::Tuple(_))
                }
            }
            "Enumerable" => Self::rbs_enumerable_interface_type_matches(args, actual_type, cache),
            "_ToH" | "_ToHash" => {
                if args.len() == 2 {
                    Self::rbs_hash_type_matches(&args[0], &args[1], actual_type, cache)
                } else {
                    matches!(actual_type, Type::Hash(_, _) | Type::Record(_))
                }
            }
            "_Range" => Self::rbs_range_interface_type_matches(args, actual_type, cache),
            "_Timeout" | "_TimeoutNSecs" => Self::rbs_numeric_type_matches(actual_type),
            "_Key" => !matches!(actual_type, Type::Untyped | Type::Todo | Type::Bot),
            _ => return None,
        };
        Some(result)
    }

    fn rbs_each_interface_type_matches(
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if !Self::is_known_enumerable_chain_receiver(actual_type) {
            return false;
        }
        if let Some(elem_arg) = args.first() {
            let elem_type = Self::enumerable_element_type(actual_type);
            if !Self::rbs_type_structurally_matches_cached(elem_arg, &elem_type, cache) {
                return false;
            }
        }
        if let Some(return_arg) = args.get(1) {
            if matches!(
                return_arg,
                rbs_ir::RbsType::Void | rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top
            ) {
                return true;
            }
            let return_type = Self::enumerable_each_return_type(actual_type);
            return Self::rbs_type_structurally_matches_cached(return_arg, &return_type, cache);
        }
        true
    }

    fn rbs_each_entry_interface_type_matches(
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if !Self::is_known_enumerable_chain_receiver(actual_type) {
            return false;
        }
        if let Some(elem_arg) = args.first() {
            let elem_type = Self::enumerable_element_type(actual_type);
            Self::rbs_type_structurally_matches_cached(elem_arg, &elem_type, cache)
        } else {
            true
        }
    }

    fn rbs_enumerable_interface_type_matches(
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if !Self::is_known_enumerable_chain_receiver(actual_type) {
            return false;
        }
        if let Some(elem_arg) = args.first() {
            let elem_type = Self::enumerable_element_type(actual_type);
            Self::rbs_type_structurally_matches_cached(elem_arg, &elem_type, cache)
        } else {
            true
        }
    }

    fn rbs_range_interface_type_matches(
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if Self::nominal_base_name(actual_type) != Some("Range") {
            return false;
        }
        if let Some(elem_arg) = args.first() {
            let elem_type = Self::extract_type_args(actual_type)
                .into_iter()
                .next()
                .unwrap_or(Type::Untyped);
            Self::rbs_type_structurally_matches_cached(elem_arg, &elem_type, cache)
        } else {
            true
        }
    }

    pub(in crate::inference) fn enumerable_each_return_type(actual_type: &Type) -> Type {
        if matches!(
            Self::nominal_base_name(actual_type),
            Some("Enumerator" | "Enumerator::Lazy")
        ) {
            Self::extract_type_args(actual_type)
                .into_iter()
                .nth(1)
                .unwrap_or(Type::Void)
        } else {
            actual_type.clone()
        }
    }

    fn rbs_each_alias_type_matches(
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        let rbs_ir::RbsType::Alias(_, args) = rbs_type else {
            return false;
        };
        if args.len() != 1 || !Self::is_known_enumerable_chain_receiver(actual_type) {
            return false;
        }
        let elem_type = Self::enumerable_element_type(actual_type);
        Self::rbs_type_structurally_matches_cached(&args[0], &elem_type, cache)
    }

    pub(in crate::inference) fn class_type_base_name(name: &str) -> &str {
        let name = name.trim_scope_prefix();
        name.split_once('[').map(|(base, _)| base).unwrap_or(name)
    }

    pub(in crate::inference) fn nominal_base_name(ty: &Type) -> Option<&str> {
        match ty {
            Type::Class(name) => Some(Self::class_name_base(name)),
            Type::Singleton(name) => Some(name.as_str()),
            Type::Generic { base, .. } => Some(base.as_str()),
            _ => None,
        }
    }

    pub(in crate::inference) fn instance_base_name(ty: &Type) -> Option<&str> {
        match ty {
            Type::Class(name) => Some(Self::class_name_base(name)),
            Type::Generic { base, .. } => Some(base.as_str()),
            _ => None,
        }
    }

    fn rbs_literal_type_matches(value: &str, actual_type: &Type) -> bool {
        match value {
            "true" => matches!(actual_type, Type::True),
            "false" => matches!(actual_type, Type::False),
            "nil" => matches!(actual_type, Type::Nil),
            s if s.starts_with(':') => {
                matches!(actual_type, Type::LiteralSymbol(actual) if actual == &s[1..])
            }
            s if s.starts_with('"') => {
                let expected = s.trim_matches('"');
                matches!(actual_type, Type::LiteralString(actual) if actual == expected)
            }
            s if s.parse::<i64>().is_ok() => {
                matches!(actual_type, Type::LiteralInteger(actual) if *actual == s.parse::<i64>().unwrap())
            }
            s if s.parse::<f64>().is_ok() => {
                matches!(actual_type, Type::LiteralFloat(actual) if actual == s)
            }
            _ => false,
        }
    }
}
