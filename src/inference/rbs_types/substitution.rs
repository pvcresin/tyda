//! Substituting type variables in RBS types.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn substitute_rbs_type_vars(
        rbs_ty: &rbs_ir::RbsType,
        vars: &HashMap<String, Type>,
    ) -> Type {
        match rbs_ty {
            rbs_ir::RbsType::Variable(name) => {
                vars.get(name.as_str()).cloned().unwrap_or(Type::Untyped)
            }
            rbs_ir::RbsType::Class(name, args) => {
                let bare = name.strip_prefix("::").unwrap_or(name);
                match bare {
                    "Integer" if args.is_empty() => Type::Integer,
                    "Float" if args.is_empty() => Type::Float,
                    "String" if args.is_empty() => Type::String,
                    "Symbol" if args.is_empty() => Type::Symbol,
                    "NilClass" if args.is_empty() => Type::Nil,
                    "TrueClass" if args.is_empty() => Type::True,
                    "FalseClass" if args.is_empty() => Type::False,
                    "Array" if args.len() == 1 => Type::Array(Some(Box::new(
                        Self::substitute_rbs_type_vars(&args[0], vars),
                    ))),
                    "Array" if args.is_empty() => Type::Array(None),
                    "Hash" if args.len() == 2 => Type::Hash(
                        Some(Box::new(Self::substitute_rbs_type_vars(&args[0], vars))),
                        Some(Box::new(Self::substitute_rbs_type_vars(&args[1], vars))),
                    ),
                    "Hash" if args.is_empty() => Type::Hash(None, None),
                    _ if !args.is_empty() && !vars.is_empty() => Type::Generic {
                        base: Sym::new(bare),
                        args: args
                            .iter()
                            .map(|a| Self::substitute_rbs_type_vars(a, vars))
                            .collect(),
                    },
                    _ => convert_rbs_type(rbs_ty),
                }
            }
            rbs_ir::RbsType::SelfType => Type::SelfType,
            rbs_ir::RbsType::ClassType => Type::Class(Sym::new("Class")),
            rbs_ir::RbsType::Union(types) => {
                let converted: Vec<Type> = types
                    .iter()
                    .map(|t| Self::substitute_rbs_type_vars(t, vars))
                    .collect();
                Type::from_type_vec(converted)
            }
            rbs_ir::RbsType::Optional(inner) => {
                let inner_ty = Self::substitute_rbs_type_vars(inner, vars);
                if inner_ty == Type::Untyped {
                    Type::Untyped
                } else {
                    inner_ty.union_with(Type::Nil)
                }
            }
            rbs_ir::RbsType::Tuple(types) => {
                let converted: Vec<Type> = types
                    .iter()
                    .map(|t| Self::substitute_rbs_type_vars(t, vars))
                    .collect();
                Type::Tuple(converted)
            }
            rbs_ir::RbsType::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: match &field.key {
                            rbs_ir::RbsRecordKey::Symbol(name) => {
                                RecordKey::Symbol(name.to_string())
                            }
                            rbs_ir::RbsRecordKey::String(name) => {
                                RecordKey::String(name.to_string())
                            }
                        },
                        value: Self::substitute_rbs_type_vars(&field.type_, vars),
                        optional: !field.required,
                    })
                    .collect(),
            ),
            rbs_ir::RbsType::Intersection(types) => {
                let converted: Vec<Type> = types
                    .iter()
                    .map(|t| Self::substitute_rbs_type_vars(t, vars))
                    .collect();
                Type::Intersection(converted)
            }
            rbs_ir::RbsType::Alias(name, args) => {
                crate::rbs::convert::convert_rbs_builtin_alias(name, args, |arg| {
                    Self::substitute_rbs_type_vars(arg, vars)
                })
                .unwrap_or_else(|| convert_rbs_type(rbs_ty))
            }
            rbs_ir::RbsType::Proc(method_type) => {
                let effective_return = Self::rbs_proc_effective_return_type(method_type);
                let return_type = Self::substitute_rbs_type_vars(&effective_return, vars);
                crate::rbs::convert::rbs_proc_type(
                    &method_type.function_type,
                    return_type,
                    |param| Self::substitute_rbs_type_vars(param, vars),
                )
            }
            _ => convert_rbs_type(rbs_ty),
        }
    }

    pub(in crate::inference) fn substitute_rbs_return_type_vars(
        rbs_ty: &rbs_ir::RbsType,
        vars: &HashMap<String, Type>,
        receiver_type: &Type,
    ) -> Type {
        match rbs_ty {
            rbs_ir::RbsType::InstanceType => match receiver_type {
                Type::Singleton(name) => Type::Class(*name),
                other => other.clone(),
            },
            rbs_ir::RbsType::ClassType => Self::rbs_class_type_for_receiver(receiver_type),
            rbs_ir::RbsType::SelfType => receiver_type.clone(),
            rbs_ir::RbsType::Class(name, args) if !args.is_empty() => {
                let bare = name.strip_prefix("::").unwrap_or(name);
                let resolved_args: Vec<Type> = args
                    .iter()
                    .map(|arg| Self::substitute_rbs_return_type_vars(arg, vars, receiver_type))
                    .collect();
                match bare {
                    "Array" if resolved_args.len() == 1 => {
                        Type::Array(Some(Box::new(resolved_args[0].clone())))
                    }
                    "Hash" if resolved_args.len() == 2 => Type::Hash(
                        Some(Box::new(resolved_args[0].clone())),
                        Some(Box::new(resolved_args[1].clone())),
                    ),
                    _ => Type::Generic {
                        base: Sym::new(bare),
                        args: resolved_args.into(),
                    },
                }
            }
            rbs_ir::RbsType::Alias(name, args) if !args.is_empty() => {
                let resolved_args: Vec<Type> = args
                    .iter()
                    .map(|arg| Self::substitute_rbs_return_type_vars(arg, vars, receiver_type))
                    .collect();
                crate::rbs::convert::convert_rbs_builtin_alias(name, args, |arg| {
                    Self::substitute_rbs_return_type_vars(arg, vars, receiver_type)
                })
                .unwrap_or_else(|| Type::Generic {
                    base: Sym::new(name.trim_scope_prefix()),
                    args: resolved_args.into(),
                })
            }
            rbs_ir::RbsType::Union(types) => Type::from_type_vec_preserve_untyped(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_return_type_vars(ty, vars, receiver_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Intersection(types) => Type::Intersection(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_return_type_vars(ty, vars, receiver_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Optional(inner) => {
                let inner_ty = Self::substitute_rbs_return_type_vars(inner, vars, receiver_type);
                if inner_ty == Type::Untyped {
                    Type::Untyped
                } else {
                    inner_ty.union_with(Type::Nil)
                }
            }
            rbs_ir::RbsType::Tuple(types) => Type::Tuple(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_return_type_vars(ty, vars, receiver_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: match &field.key {
                            rbs_ir::RbsRecordKey::Symbol(name) => {
                                RecordKey::Symbol(name.to_string())
                            }
                            rbs_ir::RbsRecordKey::String(name) => {
                                RecordKey::String(name.to_string())
                            }
                        },
                        value: Self::substitute_rbs_return_type_vars(
                            &field.type_,
                            vars,
                            receiver_type,
                        ),
                        optional: !field.required,
                    })
                    .collect(),
            ),
            rbs_ir::RbsType::Proc(method_type) => {
                let effective_return = Self::rbs_proc_effective_return_type(method_type);
                let return_type =
                    Self::substitute_rbs_return_type_vars(&effective_return, vars, receiver_type);
                crate::rbs::convert::rbs_proc_type(
                    &method_type.function_type,
                    return_type,
                    |param| Self::substitute_rbs_type_vars(param, vars),
                )
            }
            _ => Self::substitute_rbs_type_vars(rbs_ty, vars),
        }
    }

    pub(in crate::inference) fn rbs_proc_effective_return_type(
        method_type: &rbs_ir::MethodType,
    ) -> rbs_ir::RbsType {
        method_type
            .self_type
            .as_ref()
            .map(|self_type| {
                Self::substitute_rbs_self_type_in_rbs_type(
                    &method_type.function_type.return_type,
                    self_type,
                )
            })
            .unwrap_or_else(|| method_type.function_type.return_type.clone())
    }

    fn substitute_rbs_self_type_in_rbs_type(
        rbs_type: &rbs_ir::RbsType,
        self_type: &rbs_ir::RbsType,
    ) -> rbs_ir::RbsType {
        match rbs_type {
            rbs_ir::RbsType::SelfType => self_type.clone(),
            rbs_ir::RbsType::Class(name, args) => rbs_ir::RbsType::Class(
                *name,
                args.iter()
                    .map(|arg| Self::substitute_rbs_self_type_in_rbs_type(arg, self_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Alias(name, args) => rbs_ir::RbsType::Alias(
                *name,
                args.iter()
                    .map(|arg| Self::substitute_rbs_self_type_in_rbs_type(arg, self_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Union(types) => rbs_ir::RbsType::Union(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_self_type_in_rbs_type(ty, self_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Intersection(types) => rbs_ir::RbsType::Intersection(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_self_type_in_rbs_type(ty, self_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Optional(inner) => rbs_ir::RbsType::Optional(Box::new(
                Self::substitute_rbs_self_type_in_rbs_type(inner, self_type),
            )),
            rbs_ir::RbsType::Tuple(types) => rbs_ir::RbsType::Tuple(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_self_type_in_rbs_type(ty, self_type))
                    .collect(),
            ),
            rbs_ir::RbsType::Record(fields) => rbs_ir::RbsType::Record(
                fields
                    .iter()
                    .map(|field| rbs_ir::RbsRecordField {
                        key: field.key.clone(),
                        type_: Self::substitute_rbs_self_type_in_rbs_type(&field.type_, self_type),
                        required: field.required,
                    })
                    .collect(),
            ),
            rbs_ir::RbsType::Proc(method_type) => {
                let mut method_type = method_type.as_ref().clone();
                method_type.function_type.return_type = Self::substitute_rbs_self_type_in_rbs_type(
                    &method_type.function_type.return_type,
                    self_type,
                );
                if let Some(proc_self_type) = &method_type.self_type {
                    method_type.self_type = Some(Box::new(
                        Self::substitute_rbs_self_type_in_rbs_type(proc_self_type, self_type),
                    ));
                }
                method_type.type_param_bounds = method_type
                    .type_param_bounds
                    .iter()
                    .map(|(name, bound)| {
                        (
                            *name,
                            Self::substitute_rbs_self_type_in_rbs_type(bound, self_type),
                        )
                    })
                    .collect();
                method_type.type_param_lower_bounds = method_type
                    .type_param_lower_bounds
                    .iter()
                    .map(|(name, lower_bound)| {
                        (
                            *name,
                            Self::substitute_rbs_self_type_in_rbs_type(lower_bound, self_type),
                        )
                    })
                    .collect();
                rbs_ir::RbsType::Proc(Box::new(method_type))
            }
            _ => rbs_type.clone(),
        }
    }

    pub(in crate::inference) fn resolve_type_variable(
        &self,
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        vars: &mut HashMap<String, Type>,
    ) {
        match rbs_type {
            rbs_ir::RbsType::Variable(name) => {
                if let Some(existing) = vars.get(name.as_str()) {
                    let merged = existing.clone().union_with(actual_type.clone());
                    vars.insert(name.to_string(), merged);
                } else {
                    vars.insert(name.to_string(), actual_type.clone());
                }
            }
            rbs_ir::RbsType::Class(name, args) if !args.is_empty() => {
                let bare = name.strip_prefix("::").unwrap_or(name);
                match (bare, actual_type) {
                    ("Array", Type::Array(Some(inner))) if args.len() == 1 => {
                        self.resolve_type_variable(&args[0], inner, vars);
                    }
                    ("Array", Type::Tuple(elems)) if args.len() == 1 => {
                        let elem_type = Type::from_type_vec(elems.clone());
                        self.resolve_type_variable(&args[0], &elem_type, vars);
                    }
                    ("Array", Type::Union(parts)) if args.len() == 1 => {
                        let mut inner_types = Vec::new();
                        for part in parts {
                            if let Type::Array(Some(inner)) = part {
                                inner_types.push(*inner.clone());
                            }
                        }
                        if !inner_types.is_empty() {
                            let unified = Type::from_type_vec(inner_types);
                            self.resolve_type_variable(&args[0], &unified, vars);
                        }
                    }
                    ("Hash", Type::Hash(Some(k), Some(v))) if args.len() == 2 => {
                        self.resolve_type_variable(&args[0], k, vars);
                        self.resolve_type_variable(&args[1], v, vars);
                    }
                    ("Hash", Type::Record(fields)) if args.len() == 2 && !fields.is_empty() => {
                        let mut symbol_keys = false;
                        let mut string_keys = false;
                        for field in fields {
                            match &field.key {
                                RecordKey::Symbol(_) => symbol_keys = true,
                                RecordKey::String(_) => string_keys = true,
                            }
                        }
                        let key_type = match (symbol_keys, string_keys) {
                            (true, false) => Type::Symbol,
                            (false, true) => Type::String,
                            (true, true) => Type::Union(vec![Type::Symbol, Type::String]),
                            (false, false) => Type::Untyped,
                        };
                        let value_types: Vec<Type> =
                            fields.iter().map(|field| field.value.clone()).collect();
                        let value_type = Type::from_type_vec(value_types);
                        self.resolve_type_variable(&args[0], &key_type, vars);
                        self.resolve_type_variable(&args[1], &value_type, vars);
                    }
                    ("_ToH" | "_ToHash", actual) if args.len() == 2 => {
                        if let Some((key_type, value_type)) = Self::hash_like_type_args(actual) {
                            self.resolve_type_variable(&args[0], &key_type, vars);
                            self.resolve_type_variable(&args[1], &value_type, vars);
                        } else {
                            self.resolve_declared_interface_type_variables(
                                bare,
                                args,
                                actual_type,
                                vars,
                            );
                        }
                    }
                    ("_Each", actual) if args.len() == 2 => {
                        if Self::is_known_enumerable_chain_receiver(actual) {
                            let elem_type = Self::enumerable_element_type(actual);
                            let return_type = Self::enumerable_each_return_type(actual);
                            self.resolve_type_variable(&args[0], &elem_type, vars);
                            self.resolve_type_variable(&args[1], &return_type, vars);
                        } else {
                            self.resolve_declared_interface_type_variables(
                                bare,
                                args,
                                actual_type,
                                vars,
                            );
                        }
                    }
                    ("_Range", actual) if args.len() == 1 => {
                        if Self::nominal_base_name(actual) == Some("Range") {
                            let elem_type = Self::extract_type_args(actual)
                                .into_iter()
                                .next()
                                .unwrap_or(Type::Untyped);
                            self.resolve_type_variable(&args[0], &elem_type, vars);
                        } else {
                            self.resolve_declared_interface_type_variables(
                                bare,
                                args,
                                actual_type,
                                vars,
                            );
                        }
                    }
                    // _Each[U], _ToAry[U], _ToA[U], etc. are Enumerable-like interfaces.
                    // Extract the element type from concrete collection and Enumerator receivers instead of only Array/Tuple, so callers like Array#zip can resolve U.
                    (iface, actual)
                        if args.len() == 1 && (iface.starts_with('_') || iface == "Enumerable") =>
                    {
                        let elem_type = Self::enumerable_element_type(actual);
                        if elem_type != Type::Untyped {
                            self.resolve_type_variable(&args[0], &elem_type, vars);
                        } else {
                            self.resolve_declared_interface_type_variables(
                                bare,
                                args,
                                actual_type,
                                vars,
                            );
                        }
                    }
                    _ => {
                        if !self.resolve_declared_nominal_type_variables(
                            bare,
                            args,
                            actual_type,
                            vars,
                        ) {
                            self.resolve_declared_interface_type_variables(
                                bare,
                                args,
                                actual_type,
                                vars,
                            );
                        }
                    }
                }
            }
            rbs_ir::RbsType::Alias(name, args) if !args.is_empty() => {
                let bare = name.trim_scope_prefix();
                match bare {
                    "array" if args.len() == 1 => {
                        if let Some(elem_type) = Self::array_like_type_arg(actual_type) {
                            self.resolve_type_variable(&args[0], &elem_type, vars);
                        }
                    }
                    "hash" if args.len() == 2 => {
                        if let Some((key_type, value_type)) = Self::hash_like_type_args(actual_type)
                        {
                            self.resolve_type_variable(&args[0], &key_type, vars);
                            self.resolve_type_variable(&args[1], &value_type, vars);
                        }
                    }
                    "range" if args.len() == 1 => {
                        if let Some(elem_type) = Self::range_type_arg(actual_type) {
                            self.resolve_type_variable(&args[0], &elem_type, vars);
                        }
                    }
                    _ => {}
                }
            }
            rbs_ir::RbsType::Union(variants) => {
                if let Type::Union(actual_parts) = actual_type {
                    if self.record_hover_snapshots {
                        for actual_part in actual_parts {
                            let mut matched = false;
                            for variant in variants
                                .iter()
                                .filter(|v| !matches!(v, rbs_ir::RbsType::Variable(_)))
                            {
                                if Self::rbs_type_structurally_matches(variant, actual_part) {
                                    self.resolve_type_variable(variant, actual_part, vars);
                                    matched = true;
                                    break;
                                }
                            }
                            if !matched
                                && let Some(first_var) = variants
                                    .iter()
                                    .find(|v| matches!(v, rbs_ir::RbsType::Variable(_)))
                            {
                                self.resolve_type_variable(first_var, actual_part, vars);
                            }
                        }
                    } else {
                        let non_var_variants: Vec<_> = variants
                            .iter()
                            .filter(|v| !matches!(v, rbs_ir::RbsType::Variable(_)))
                            .collect();
                        let mut matched = false;
                        for actual_part in actual_parts {
                            for variant in &non_var_variants {
                                if Self::rbs_type_structurally_matches(variant, actual_part) {
                                    self.resolve_type_variable(variant, actual_part, vars);
                                    matched = true;
                                    break;
                                }
                            }
                        }
                        if !matched
                            && let Some(first_var) = variants
                                .iter()
                                .find(|v| matches!(v, rbs_ir::RbsType::Variable(_)))
                        {
                            self.resolve_type_variable(first_var, actual_type, vars);
                        }
                    }
                } else {
                    for variant in variants {
                        if Self::rbs_type_structurally_matches(variant, actual_type) {
                            self.resolve_type_variable(variant, actual_type, vars);
                            return;
                        }
                    }
                    if let Some(first_var) = variants
                        .iter()
                        .find(|v| matches!(v, rbs_ir::RbsType::Variable(_)))
                    {
                        self.resolve_type_variable(first_var, actual_type, vars);
                    }
                }
            }
            rbs_ir::RbsType::Intersection(parts) if self.record_hover_snapshots => {
                if let Type::Intersection(actual_parts) = actual_type {
                    for part in parts {
                        let mut matched = false;
                        for actual_part in actual_parts {
                            if Self::rbs_type_structurally_matches(part, actual_part) {
                                self.resolve_type_variable(part, actual_part, vars);
                                matched = true;
                            }
                        }
                        if !matched && let rbs_ir::RbsType::Variable(_) = part {
                            self.resolve_type_variable(part, actual_type, vars);
                        }
                    }
                } else {
                    for part in parts {
                        if matches!(part, rbs_ir::RbsType::Variable(_))
                            || Self::rbs_type_structurally_matches(part, actual_type)
                        {
                            self.resolve_type_variable(part, actual_type, vars);
                        }
                    }
                }
            }
            rbs_ir::RbsType::Tuple(rbs_elems) => {
                if let Type::Tuple(actual_elems) = actual_type {
                    for (rbs_e, actual_e) in rbs_elems.iter().zip(actual_elems.iter()) {
                        self.resolve_type_variable(rbs_e, actual_e, vars);
                    }
                }
            }
            rbs_ir::RbsType::Record(rbs_fields) => {
                if let Type::Record(actual_fields) = actual_type {
                    for rbs_field in rbs_fields {
                        if let Some(actual_field) = actual_fields
                            .iter()
                            .find(|field| Self::rbs_record_key_matches(&rbs_field.key, &field.key))
                        {
                            self.resolve_type_variable(&rbs_field.type_, &actual_field.value, vars);
                        }
                    }
                }
            }
            rbs_ir::RbsType::Optional(inner) => {
                let non_nil = match actual_type {
                    Type::Union(parts) => {
                        let non_nil: Vec<Type> = parts
                            .iter()
                            .filter(|t| !matches!(t, Type::Nil))
                            .cloned()
                            .collect();
                        Type::from_type_vec(non_nil)
                    }
                    _ => actual_type.clone(),
                };
                self.resolve_type_variable(inner, &non_nil, vars);
            }
            rbs_ir::RbsType::Proc(method_type) => {
                if let Type::Proc(proc_type) = actual_type {
                    let expected_return = Self::rbs_proc_effective_return_type(method_type);
                    self.resolve_type_variable(&expected_return, &proc_type.return_type, vars);
                }
            }
            _ => {}
        }
    }

    fn resolve_declared_nominal_type_variables(
        &self,
        target_name: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        vars: &mut HashMap<String, Type>,
    ) -> bool {
        if args.is_empty() {
            return false;
        }
        if let Type::Union(parts) = actual_type {
            let mut resolved_any = false;
            for part in parts {
                resolved_any |=
                    self.resolve_declared_nominal_type_variables(target_name, args, part, vars);
            }
            return resolved_any;
        }

        let Some(actual_name) = Self::instance_base_name(actual_type) else {
            return false;
        };
        let actual_class = actual_name.trim_scope_prefix();
        let target_class = Self::class_type_base_name(target_name).trim_scope_prefix();
        if !self.registry_class_or_module_type_matches(actual_class, target_class) {
            return false;
        }

        let actual_args = Self::extract_type_args(actual_type);
        let actual_vars = self.class_type_vars_from_args(actual_class, &actual_args);
        let Some(target_vars) = self.class_type_vars_for_ancestor_owner(
            actual_class,
            target_class,
            &actual_vars,
            &mut HashSet::new(),
        ) else {
            return false;
        };
        let target_params = self.registry.get_class_type_params(target_class);
        if target_params.len() < args.len() {
            return false;
        }

        let mut resolved_any = false;
        for (index, rbs_arg) in args.iter().enumerate() {
            let Some(param_name) = target_params.get(index) else {
                continue;
            };
            let Some(actual_arg) = target_vars.get(param_name) else {
                continue;
            };
            self.resolve_type_variable(rbs_arg, actual_arg, vars);
            resolved_any = true;
        }
        resolved_any
    }

    fn array_like_type_arg(actual_type: &Type) -> Option<Type> {
        match actual_type {
            Type::Array(Some(inner)) => Some(*inner.clone()),
            Type::Tuple(elems) if !elems.is_empty() => Some(Type::from_type_vec(elems.clone())),
            Type::Union(parts) => {
                let elems: Vec<Type> = parts.iter().filter_map(Self::array_like_type_arg).collect();
                (!elems.is_empty()).then(|| Type::from_type_vec(elems))
            }
            _ => None,
        }
    }

    fn hash_like_type_args(actual_type: &Type) -> Option<(Type, Type)> {
        match actual_type {
            Type::Hash(Some(key), Some(value)) => Some((*key.clone(), *value.clone())),
            Type::Record(fields) if !fields.is_empty() => {
                let mut symbol_keys = false;
                let mut string_keys = false;
                for field in fields {
                    match &field.key {
                        RecordKey::Symbol(_) => symbol_keys = true,
                        RecordKey::String(_) => string_keys = true,
                    }
                }
                let key_type = match (symbol_keys, string_keys) {
                    (true, false) => Type::Symbol,
                    (false, true) => Type::String,
                    (true, true) => Type::Union(vec![Type::Symbol, Type::String]),
                    (false, false) => Type::Untyped,
                };
                let value_type =
                    Type::from_type_vec(fields.iter().map(|field| field.value.clone()).collect());
                Some((key_type, value_type))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn range_type_arg(actual_type: &Type) -> Option<Type> {
        (Self::nominal_base_name(actual_type) == Some("Range")).then(|| {
            Self::extract_type_args(actual_type)
                .into_iter()
                .next()
                .unwrap_or(Type::Untyped)
        })
    }

    fn resolve_declared_interface_type_variables(
        &self,
        interface_name: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        vars: &mut HashMap<String, Type>,
    ) {
        if let Type::Union(parts) = actual_type {
            for part in parts {
                self.resolve_declared_interface_type_variables(interface_name, args, part, vars);
            }
            return;
        }

        let short_name = interface_name
            .rsplit_once("::")
            .map_or(interface_name, |(_, tail)| tail);
        if !short_name.starts_with('_') {
            return;
        }
        if !self.rbs_named_declared_interface_type_matches(interface_name, actual_type) {
            return;
        }

        let Some(interface_data) = self.registry.class_data_for(interface_name) else {
            return;
        };
        if !interface_data.is_module {
            return;
        }
        let interface_type_bindings = self.rbs_interface_type_bindings(
            interface_name,
            &interface_data.cold().class_type_params,
            args,
        );
        let required_methods =
            self.declared_interface_required_methods(interface_name, &interface_type_bindings);
        let Some(actual_class) = self.type_to_class_name(actual_type) else {
            return;
        };
        let receiver_type = Type::Class(Sym::new(&actual_class));

        for required_method in &required_methods {
            for (owner, is_singleton) in self.registry.resolve_method_call_owners(
                &actual_class,
                &required_method.name,
                false,
            ) {
                let Some(actual_method) =
                    self.registry
                        .lookup_method_def(&owner, &required_method.name, is_singleton)
                else {
                    continue;
                };
                self.resolve_type_variables_from_interface_method(
                    required_method,
                    actual_method,
                    &receiver_type,
                    &HashMap::new(),
                    vars,
                );
            }
        }
    }

    pub(in crate::inference) fn rbs_interface_type_bindings(
        &self,
        interface_name: &str,
        type_params: &[String],
        args: &[rbs_ir::RbsType],
    ) -> HashMap<String, rbs_ir::RbsType> {
        let bounds = self.registry.get_class_type_param_bounds(interface_name);
        let defaults = self.registry.get_class_type_param_defaults(interface_name);
        let mut bindings = HashMap::new();
        for (index, param) in type_params.iter().enumerate() {
            if let Some(arg) = args.get(index) {
                bindings.insert(param.clone(), arg.clone());
            } else if let Some((_, default_type)) = defaults
                .iter()
                .find(|(default_param, _)| default_param == param)
                && let Some(default_rbs_type) = crate::rbs::import::type_to_rbs_type(default_type)
            {
                bindings.insert(param.clone(), default_rbs_type);
            } else if let Some((_, bound_type)) =
                bounds.iter().find(|(bound_param, _)| bound_param == param)
            {
                let bound_type = Self::substitute_rbs_interface_type_params(bound_type, &bindings);
                if !matches!(bound_type, rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top) {
                    bindings.insert(param.clone(), bound_type);
                }
            }
        }
        bindings
    }

    fn resolve_type_variables_from_interface_method(
        &self,
        interface_method: &MethodDef,
        actual_method: &MethodDef,
        receiver_type: &Type,
        interface_type_bindings: &HashMap<String, rbs_ir::RbsType>,
        vars: &mut HashMap<String, Type>,
    ) {
        if interface_method.rbs_method_types.is_empty() {
            return;
        }

        for interface_mt in interface_method.rbs_method_types.iter() {
            if actual_method.rbs_method_types.is_empty() {
                let interface_return = Self::substitute_rbs_interface_type_params(
                    &interface_mt.function_type.return_type,
                    interface_type_bindings,
                );
                self.resolve_type_variable(&interface_return, &actual_method.raw_return_type, vars);
                continue;
            }

            for actual_mt in actual_method.rbs_method_types.iter() {
                let type_vars = HashMap::new();
                let actual_return = Self::substitute_rbs_return_type_vars(
                    &actual_mt.function_type.return_type,
                    &type_vars,
                    receiver_type,
                );
                let interface_return = Self::substitute_rbs_interface_type_params(
                    &interface_mt.function_type.return_type,
                    interface_type_bindings,
                );
                self.resolve_type_variable(&interface_return, &actual_return, vars);
                if let (Some(interface_block), Some(actual_block)) =
                    (interface_mt.block.as_ref(), actual_mt.block.as_ref())
                {
                    self.resolve_type_variables_from_interface_block_function(
                        &interface_block.function_type,
                        &actual_block.function_type,
                        receiver_type,
                        interface_type_bindings,
                        vars,
                    );
                }
            }
        }
    }

    fn resolve_type_variables_from_interface_block_function(
        &self,
        interface_ft: &rbs_ir::FunctionType,
        actual_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        interface_type_bindings: &HashMap<String, rbs_ir::RbsType>,
        vars: &mut HashMap<String, Type>,
    ) {
        let type_vars = HashMap::new();
        for count in Self::rbs_function_type_representative_arg_counts(actual_ft) {
            if !Self::rbs_function_type_accepts_positional_arg_count(interface_ft, count) {
                continue;
            }
            for index in 0..count {
                let Some(interface_param) =
                    Self::rbs_positional_param_type_for_arg(interface_ft, count, index)
                else {
                    continue;
                };
                let Some(actual_param) =
                    Self::rbs_positional_param_type_for_arg(actual_ft, count, index)
                else {
                    continue;
                };
                let actual_type =
                    Self::substitute_rbs_return_type_vars(actual_param, &type_vars, receiver_type);
                let interface_param = Self::substitute_rbs_interface_type_params(
                    interface_param,
                    interface_type_bindings,
                );
                self.resolve_type_variable(&interface_param, &actual_type, vars);
            }
        }

        self.resolve_type_variables_from_interface_function_keywords(
            interface_ft,
            actual_ft,
            receiver_type,
            interface_type_bindings,
            vars,
        );
    }

    fn resolve_type_variables_from_interface_function_keywords(
        &self,
        interface_ft: &rbs_ir::FunctionType,
        actual_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        interface_type_bindings: &HashMap<String, rbs_ir::RbsType>,
        vars: &mut HashMap<String, Type>,
    ) {
        let type_vars = HashMap::new();
        for (keyword, interface_param) in interface_ft
            .required_keywords
            .iter()
            .chain(interface_ft.optional_keywords.iter())
        {
            let Some(actual_param) = Self::rbs_function_type_keyword_param(actual_ft, keyword)
            else {
                continue;
            };
            let actual_type = Self::substitute_rbs_return_type_vars(
                &actual_param.type_,
                &type_vars,
                receiver_type,
            );
            let interface_param = Self::substitute_rbs_interface_type_params(
                &interface_param.type_,
                interface_type_bindings,
            );
            self.resolve_type_variable(&interface_param, &actual_type, vars);
        }

        let Some(interface_rest) = &interface_ft.rest_keywords else {
            return;
        };
        let interface_rest = Self::substitute_rbs_interface_type_params(
            &interface_rest.type_,
            interface_type_bindings,
        );
        for (_, actual_param) in actual_ft
            .required_keywords
            .iter()
            .chain(actual_ft.optional_keywords.iter())
        {
            let actual_type = Self::substitute_rbs_return_type_vars(
                &actual_param.type_,
                &type_vars,
                receiver_type,
            );
            self.resolve_type_variable(&interface_rest, &actual_type, vars);
        }
        if let Some(actual_rest) = &actual_ft.rest_keywords {
            let actual_type = Self::substitute_rbs_return_type_vars(
                &actual_rest.type_,
                &type_vars,
                receiver_type,
            );
            self.resolve_type_variable(&interface_rest, &actual_type, vars);
        }
    }

    pub(in crate::inference) fn substitute_rbs_interface_type_params(
        rbs_type: &rbs_ir::RbsType,
        bindings: &HashMap<String, rbs_ir::RbsType>,
    ) -> rbs_ir::RbsType {
        match rbs_type {
            rbs_ir::RbsType::Variable(name) => bindings
                .get(name.as_str())
                .cloned()
                .unwrap_or_else(|| rbs_type.clone()),
            rbs_ir::RbsType::Class(name, args) | rbs_ir::RbsType::Alias(name, args)
                if args.is_empty() =>
            {
                let bare = name.trim_scope_prefix();
                bindings
                    .get(bare)
                    .cloned()
                    .unwrap_or_else(|| rbs_type.clone())
            }
            rbs_ir::RbsType::Class(name, args) => rbs_ir::RbsType::Class(
                *name,
                args.iter()
                    .map(|arg| Self::substitute_rbs_interface_type_params(arg, bindings))
                    .collect(),
            ),
            rbs_ir::RbsType::Alias(name, args) => rbs_ir::RbsType::Alias(
                *name,
                args.iter()
                    .map(|arg| Self::substitute_rbs_interface_type_params(arg, bindings))
                    .collect(),
            ),
            rbs_ir::RbsType::Union(types) => rbs_ir::RbsType::Union(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_interface_type_params(ty, bindings))
                    .collect(),
            ),
            rbs_ir::RbsType::Intersection(types) => rbs_ir::RbsType::Intersection(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_interface_type_params(ty, bindings))
                    .collect(),
            ),
            rbs_ir::RbsType::Optional(inner) => rbs_ir::RbsType::Optional(Box::new(
                Self::substitute_rbs_interface_type_params(inner, bindings),
            )),
            rbs_ir::RbsType::Tuple(types) => rbs_ir::RbsType::Tuple(
                types
                    .iter()
                    .map(|ty| Self::substitute_rbs_interface_type_params(ty, bindings))
                    .collect(),
            ),
            rbs_ir::RbsType::Record(fields) => rbs_ir::RbsType::Record(
                fields
                    .iter()
                    .map(|field| rbs_ir::RbsRecordField {
                        key: field.key.clone(),
                        type_: Self::substitute_rbs_interface_type_params(&field.type_, bindings),
                        required: field.required,
                    })
                    .collect(),
            ),
            rbs_ir::RbsType::Proc(method_type) => rbs_ir::RbsType::Proc(Box::new(
                Self::substitute_rbs_interface_method_type_params(method_type, bindings),
            )),
            _ => rbs_type.clone(),
        }
    }

    pub(in crate::inference) fn substitute_rbs_interface_method_type_params(
        method_type: &rbs_ir::MethodType,
        bindings: &HashMap<String, rbs_ir::RbsType>,
    ) -> rbs_ir::MethodType {
        rbs_ir::MethodType {
            function_type: Self::substitute_rbs_interface_function_type_params(
                &method_type.function_type,
                bindings,
            ),
            block: method_type.block.as_deref().map(|block| {
                Box::new(rbs_ir::BlockType {
                    function_type: Self::substitute_rbs_interface_function_type_params(
                        &block.function_type,
                        bindings,
                    ),
                    required: block.required,
                    self_type: block.self_type.as_deref().map(|ty| {
                        Box::new(Self::substitute_rbs_interface_type_params(ty, bindings))
                    }),
                })
            }),
            self_type: method_type
                .self_type
                .as_deref()
                .map(|ty| Box::new(Self::substitute_rbs_interface_type_params(ty, bindings))),
            type_params: method_type.type_params.clone(),
            type_param_bounds: method_type
                .type_param_bounds
                .iter()
                .map(|(name, bound)| {
                    (
                        *name,
                        Self::substitute_rbs_interface_type_params(bound, bindings),
                    )
                })
                .collect(),
            type_param_lower_bounds: method_type
                .type_param_lower_bounds
                .iter()
                .map(|(name, lower_bound)| {
                    (
                        *name,
                        Self::substitute_rbs_interface_type_params(lower_bound, bindings),
                    )
                })
                .collect(),
            annotations: method_type.annotations.clone(),
        }
    }

    fn substitute_rbs_interface_function_type_params(
        ft: &rbs_ir::FunctionType,
        bindings: &HashMap<String, rbs_ir::RbsType>,
    ) -> rbs_ir::FunctionType {
        let convert_param = |param: &rbs_ir::FunctionParam| rbs_ir::FunctionParam {
            type_: Self::substitute_rbs_interface_type_params(&param.type_, bindings),
            name: param.name,
        };
        rbs_ir::FunctionType {
            required_positionals: ft.required_positionals.iter().map(convert_param).collect(),
            optional_positionals: ft.optional_positionals.iter().map(convert_param).collect(),
            rest_positionals: ft
                .rest_positionals
                .as_deref()
                .map(|param| Box::new(convert_param(param))),
            trailing_positionals: ft.trailing_positionals.iter().map(convert_param).collect(),
            required_keywords: ft
                .required_keywords
                .iter()
                .map(|(name, param)| (*name, convert_param(param)))
                .collect(),
            optional_keywords: ft
                .optional_keywords
                .iter()
                .map(|(name, param)| (*name, convert_param(param)))
                .collect(),
            rest_keywords: ft
                .rest_keywords
                .as_deref()
                .map(|param| Box::new(convert_param(param))),
            return_type: Self::substitute_rbs_interface_type_params(&ft.return_type, bindings),
        }
    }
}
