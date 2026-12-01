//! Subtype relations between RBS types and registry classes.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn rbs_return_type_structurally_matches_cached(
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if matches!(actual_type, Type::Bot) {
            return true;
        }
        if !Self::rbs_type_mentions_self(rbs_type) {
            return Self::rbs_type_structurally_matches_cached(rbs_type, actual_type, cache);
        }

        let key = (
            rbs_type as *const rbs_ir::RbsType as usize,
            actual_type.clone(),
        );
        if let Some(cached) = cache.get(&key) {
            return *cached;
        }

        let result = if let Type::Union(parts) = actual_type {
            parts.iter().all(|part| {
                Self::rbs_return_type_structurally_matches_cached(
                    rbs_type,
                    part,
                    receiver_type,
                    cache,
                )
            })
        } else {
            match rbs_type {
                rbs_ir::RbsType::SelfType => {
                    Self::type_matches_receiver_type(actual_type, receiver_type)
                }
                rbs_ir::RbsType::InstanceType => {
                    let expected = Self::rbs_instance_type_for_receiver(receiver_type);
                    actual_type == &expected || actual_type == &expected.widen()
                }
                rbs_ir::RbsType::ClassType => {
                    let expected = Self::rbs_class_type_for_receiver(receiver_type);
                    actual_type == &expected
                        || matches!(actual_type, Type::Class(name) if name == "Class")
                }
                rbs_ir::RbsType::Class(name, args) => {
                    let bare = name.strip_prefix("::").unwrap_or(name);
                    match bare {
                        "Array" if args.len() == 1 => Self::rbs_return_array_type_matches(
                            &args[0],
                            actual_type,
                            receiver_type,
                            cache,
                        ),
                        "Hash" if args.len() == 2 => Self::rbs_return_hash_type_matches(
                            &args[0],
                            &args[1],
                            actual_type,
                            receiver_type,
                            cache,
                        ),
                        _ => Self::rbs_return_named_class_type_matches(
                            bare,
                            args,
                            actual_type,
                            receiver_type,
                            cache,
                        ),
                    }
                }
                rbs_ir::RbsType::Union(variants) => variants.iter().any(|variant| {
                    Self::rbs_return_type_structurally_matches_cached(
                        variant,
                        actual_type,
                        receiver_type,
                        cache,
                    )
                }),
                rbs_ir::RbsType::Intersection(parts) => parts.iter().all(|part| {
                    Self::rbs_return_type_structurally_matches_cached(
                        part,
                        actual_type,
                        receiver_type,
                        cache,
                    )
                }),
                rbs_ir::RbsType::Optional(inner) => {
                    matches!(actual_type, Type::Nil)
                        || Self::rbs_return_type_structurally_matches_cached(
                            inner,
                            actual_type,
                            receiver_type,
                            cache,
                        )
                }
                rbs_ir::RbsType::Tuple(elems) => match actual_type {
                    Type::Tuple(actual_elems) if actual_elems.len() == elems.len() => {
                        elems.iter().zip(actual_elems.iter()).all(|(rbs, actual)| {
                            Self::rbs_return_type_structurally_matches_cached(
                                rbs,
                                actual,
                                receiver_type,
                                cache,
                            )
                        })
                    }
                    _ => false,
                },
                rbs_ir::RbsType::Record(fields) => {
                    Self::rbs_return_record_type_matches(fields, actual_type, receiver_type, cache)
                }
                _ => Self::rbs_type_structurally_matches_cached(rbs_type, actual_type, cache),
            }
        };

        cache.insert(key, result);
        result
    }

    pub(in crate::inference) fn rbs_param_type_structurally_matches_cached(
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if Self::rbs_type_mentions_self(rbs_type) {
            Self::rbs_return_type_structurally_matches_cached(
                rbs_type,
                actual_type,
                receiver_type,
                cache,
            )
        } else {
            Self::rbs_type_structurally_matches_cached(rbs_type, actual_type, cache)
        }
    }

    pub(in crate::inference) fn rbs_param_type_structurally_matches_with_registry_cached(
        &self,
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if Self::rbs_param_type_structurally_matches_cached(
            rbs_type,
            actual_type,
            receiver_type,
            cache,
        ) {
            return true;
        }
        self.rbs_type_matches_registry_relations_cached(rbs_type, actual_type, receiver_type, cache)
    }

    pub(in crate::inference) fn rbs_type_matches_registry_relations_cached(
        &self,
        rbs_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if Self::is_unresolved_call_arg_type(actual_type) {
            return true;
        }
        if let Type::Union(parts) = actual_type {
            return parts.iter().all(|part| {
                self.rbs_type_matches_registry_relations_cached(
                    rbs_type,
                    part,
                    receiver_type,
                    cache,
                )
            });
        }

        match rbs_type {
            rbs_ir::RbsType::Singleton(name) => {
                let Type::Singleton(actual) = actual_type else {
                    return false;
                };
                let actual_class = Self::class_type_base_name(actual).trim_scope_prefix();
                let target_class = Self::class_type_base_name(name).trim_scope_prefix();
                self.registry_class_is_or_subclass_of_target(
                    actual_class,
                    target_class,
                    &mut HashSet::new(),
                )
            }
            rbs_ir::RbsType::Class(name, args) | rbs_ir::RbsType::Alias(name, args) => {
                let bare = name.trim_scope_prefix();
                match bare {
                    "Array" | "array" if args.len() == 1 => match actual_type {
                        Type::Array(Some(inner)) => self
                            .rbs_param_type_structurally_matches_with_registry_cached(
                                &args[0],
                                inner,
                                receiver_type,
                                cache,
                            ),
                        Type::Tuple(elems) => elems.iter().all(|elem| {
                            self.rbs_param_type_structurally_matches_with_registry_cached(
                                &args[0],
                                elem,
                                receiver_type,
                                cache,
                            )
                        }),
                        _ => false,
                    },
                    "Hash" | "hash" if args.len() == 2 => match actual_type {
                        Type::Hash(Some(actual_key), Some(actual_value)) => {
                            self.rbs_param_type_structurally_matches_with_registry_cached(
                                &args[0],
                                actual_key,
                                receiver_type,
                                cache,
                            ) && self.rbs_param_type_structurally_matches_with_registry_cached(
                                &args[1],
                                actual_value,
                                receiver_type,
                                cache,
                            )
                        }
                        Type::Record(fields) => fields.iter().all(|field| {
                            let key = Self::record_key_type(&field.key);
                            self.rbs_param_type_structurally_matches_with_registry_cached(
                                &args[0],
                                &key,
                                receiver_type,
                                cache,
                            ) && self.rbs_param_type_structurally_matches_with_registry_cached(
                                &args[1],
                                &field.value,
                                receiver_type,
                                cache,
                            )
                        }),
                        _ => false,
                    },
                    _ => {
                        (if args.is_empty() {
                            self.rbs_named_nominal_type_matches(bare, actual_type)
                        } else {
                            self.rbs_named_nominal_type_matches_with_args(
                                bare,
                                args,
                                actual_type,
                                receiver_type,
                                cache,
                            )
                        }) || self.rbs_named_declared_interface_type_matches_with_args(
                            bare,
                            args,
                            actual_type,
                        ) || Self::rbs_equality_interface_matches(bare)
                    }
                }
            }
            rbs_ir::RbsType::Union(variants) => variants.iter().any(|variant| {
                self.rbs_param_type_structurally_matches_with_registry_cached(
                    variant,
                    actual_type,
                    receiver_type,
                    cache,
                )
            }),
            rbs_ir::RbsType::Intersection(parts) => parts.iter().all(|part| {
                self.rbs_param_type_structurally_matches_with_registry_cached(
                    part,
                    actual_type,
                    receiver_type,
                    cache,
                )
            }),
            rbs_ir::RbsType::Optional(inner) => {
                matches!(actual_type, Type::Nil)
                    || self.rbs_param_type_structurally_matches_with_registry_cached(
                        inner,
                        actual_type,
                        receiver_type,
                        cache,
                    )
            }
            rbs_ir::RbsType::Tuple(elems) => match actual_type {
                Type::Tuple(actual_elems) if actual_elems.len() == elems.len() => {
                    elems.iter().zip(actual_elems.iter()).all(|(rbs, actual)| {
                        self.rbs_param_type_structurally_matches_with_registry_cached(
                            rbs,
                            actual,
                            receiver_type,
                            cache,
                        )
                    })
                }
                _ => false,
            },
            rbs_ir::RbsType::Record(fields) => match actual_type {
                Type::Record(actual_fields) => fields.iter().all(|rbs_field| {
                    match actual_fields
                        .iter()
                        .find(|field| Self::rbs_record_key_matches(&rbs_field.key, &field.key))
                    {
                        Some(field) => {
                            (!rbs_field.required || !field.optional)
                                && self.rbs_param_type_structurally_matches_with_registry_cached(
                                    &rbs_field.type_,
                                    &field.value,
                                    receiver_type,
                                    cache,
                                )
                        }
                        None => !rbs_field.required,
                    }
                }),
                _ => false,
            },
            _ => false,
        }
    }

    fn rbs_named_nominal_type_matches_with_args(
        &self,
        target_name: &str,
        target_args: &[rbs_ir::RbsType],
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if target_args.is_empty() {
            return self.rbs_named_nominal_type_matches(target_name, actual_type);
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
        if target_params.len() < target_args.len() {
            return false;
        }

        target_args.iter().enumerate().all(|(index, expected_arg)| {
            let Some(param_name) = target_params.get(index) else {
                return false;
            };
            let Some(actual_arg) = target_vars.get(param_name) else {
                return false;
            };
            self.rbs_param_type_structurally_matches_with_registry_cached(
                expected_arg,
                actual_arg,
                receiver_type,
                cache,
            )
        })
    }

    fn rbs_named_nominal_type_matches(&self, target_name: &str, actual_type: &Type) -> bool {
        if let Type::Union(parts) = actual_type {
            return parts
                .iter()
                .all(|part| self.rbs_named_nominal_type_matches(target_name, part));
        }

        let Some(actual_class) = self.nominal_actual_class_name(actual_type) else {
            return false;
        };
        self.registry_class_or_module_type_matches(&actual_class, target_name)
    }

    fn nominal_actual_class_name(&self, actual_type: &Type) -> Option<String> {
        match actual_type {
            Type::Singleton(_) => None,
            Type::Class(name) => Some(Self::class_type_base_name(name).to_string()),
            Type::Generic { base, .. } => Some(base.as_str().to_string()),
            other => self.type_to_class_name(other),
        }
    }

    pub(in crate::inference) fn registry_class_or_module_type_matches(
        &self,
        class_name: &str,
        target_name: &str,
    ) -> bool {
        let class_name = Self::class_type_base_name(class_name).trim_scope_prefix();
        let target_name = Self::class_type_base_name(target_name).trim_scope_prefix();
        if class_name == target_name {
            return true;
        }
        if self
            .registry
            .class_data_for(target_name)
            .is_some_and(|data| data.is_module)
        {
            self.registry_class_includes_module_target(class_name, target_name, &mut HashSet::new())
        } else {
            self.registry_class_is_or_subclass_of_target(
                class_name,
                target_name,
                &mut HashSet::new(),
            )
        }
    }

    fn registry_class_is_or_subclass_of_target(
        &self,
        class_name: &str,
        target_name: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(class_name.to_string()) {
            return false;
        }
        if class_name == target_name {
            return true;
        }
        self.registry
            .get_superclass(class_name)
            .map(str::to_string)
            .is_some_and(|superclass| {
                self.registry_class_is_or_subclass_of_target(&superclass, target_name, seen)
            })
    }

    fn registry_class_includes_module_target(
        &self,
        class_name: &str,
        target_module: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(class_name.to_string()) {
            return false;
        }
        if class_name == target_module {
            return true;
        }
        let Some(data) = self.registry.class_data_for(class_name) else {
            return false;
        };

        let mixins: Vec<String> = data
            .mixins
            .iter()
            .filter(|mixin| mixin.kind != MixinKind::Extend)
            .map(|mixin| mixin.module_name.as_ref().to_string())
            .collect();
        let superclass = self.registry.get_superclass(class_name).map(str::to_string);
        for mixin in mixins {
            if mixin == target_module
                || self.registry_module_includes_module_target(
                    &mixin,
                    target_module,
                    &mut HashSet::new(),
                )
            {
                return true;
            }
        }

        superclass.is_some_and(|superclass| {
            self.registry_class_includes_module_target(&superclass, target_module, seen)
        })
    }

    fn registry_module_includes_module_target(
        &self,
        module_name: &str,
        target_module: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(module_name.to_string()) {
            return false;
        }
        if module_name == target_module {
            return true;
        }
        let Some(data) = self.registry.class_data_for(module_name) else {
            return false;
        };

        let mixins: Vec<String> = data
            .mixins
            .iter()
            .filter(|mixin| mixin.kind != MixinKind::Extend)
            .map(|mixin| mixin.module_name.as_ref().to_string())
            .collect();
        mixins.into_iter().any(|mixin| {
            mixin == target_module
                || self.registry_module_includes_module_target(&mixin, target_module, seen)
        })
    }

    fn rbs_type_mentions_self(rbs_type: &rbs_ir::RbsType) -> bool {
        match rbs_type {
            rbs_ir::RbsType::SelfType
            | rbs_ir::RbsType::InstanceType
            | rbs_ir::RbsType::ClassType => true,
            rbs_ir::RbsType::Class(_, args)
            | rbs_ir::RbsType::Alias(_, args)
            | rbs_ir::RbsType::Union(args)
            | rbs_ir::RbsType::Intersection(args)
            | rbs_ir::RbsType::Tuple(args) => args.iter().any(Self::rbs_type_mentions_self),
            rbs_ir::RbsType::Optional(inner) => Self::rbs_type_mentions_self(inner),
            rbs_ir::RbsType::Record(fields) => fields
                .iter()
                .any(|field| Self::rbs_type_mentions_self(&field.type_)),
            rbs_ir::RbsType::Proc(method_type) => Self::rbs_method_type_mentions_self(method_type),
            _ => false,
        }
    }

    fn rbs_method_type_mentions_self(method_type: &rbs_ir::MethodType) -> bool {
        Self::rbs_function_type_mentions_self(&method_type.function_type)
            || method_type
                .self_type
                .as_deref()
                .is_some_and(Self::rbs_type_mentions_self)
            || method_type
                .type_param_bounds
                .iter()
                .any(|(_, bound)| Self::rbs_type_mentions_self(bound))
            || method_type
                .type_param_lower_bounds
                .iter()
                .any(|(_, lower_bound)| Self::rbs_type_mentions_self(lower_bound))
            || method_type.block.as_deref().is_some_and(|block| {
                Self::rbs_function_type_mentions_self(&block.function_type)
                    || block
                        .self_type
                        .as_deref()
                        .is_some_and(Self::rbs_type_mentions_self)
            })
    }

    fn rbs_function_type_mentions_self(ft: &rbs_ir::FunctionType) -> bool {
        ft.required_positionals
            .iter()
            .chain(ft.optional_positionals.iter())
            .any(|param| Self::rbs_type_mentions_self(&param.type_))
            || ft
                .rest_positionals
                .as_ref()
                .is_some_and(|param| Self::rbs_type_mentions_self(&param.type_))
            || ft
                .trailing_positionals
                .iter()
                .any(|param| Self::rbs_type_mentions_self(&param.type_))
            || ft
                .required_keywords
                .iter()
                .chain(ft.optional_keywords.iter())
                .any(|(_, param)| Self::rbs_type_mentions_self(&param.type_))
            || ft
                .rest_keywords
                .as_ref()
                .is_some_and(|param| Self::rbs_type_mentions_self(&param.type_))
            || Self::rbs_type_mentions_self(&ft.return_type)
    }

    fn type_matches_receiver_type(actual_type: &Type, receiver_type: &Type) -> bool {
        actual_type == receiver_type || actual_type == &receiver_type.widen()
    }

    pub(in crate::inference) fn rbs_class_type_for_receiver(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Class(name) => Type::Singleton(Sym::new(Self::class_type_base_name(name))),
            Type::Generic { base, .. } => Type::Singleton(*base),
            Type::Singleton(name) => Type::Singleton(*name),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(Self::rbs_class_type_for_receiver)
                    .collect(),
            ),
            _ => Type::Class(Sym::new("Class")),
        }
    }

    pub(in crate::inference) fn rbs_instance_type_for_receiver(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Singleton(name) => Type::Class(*name),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(Self::rbs_instance_type_for_receiver)
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn rbs_return_array_type_matches(
        elem_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        match actual_type {
            Type::Array(Some(inner)) => Self::rbs_return_type_structurally_matches_cached(
                elem_type,
                inner,
                receiver_type,
                cache,
            ),
            Type::Tuple(elems) => elems.iter().all(|elem| {
                Self::rbs_return_type_structurally_matches_cached(
                    elem_type,
                    elem,
                    receiver_type,
                    cache,
                )
            }),
            _ => Self::rbs_array_type_matches(elem_type, actual_type, cache),
        }
    }

    fn rbs_return_hash_type_matches(
        key_type: &rbs_ir::RbsType,
        value_type: &rbs_ir::RbsType,
        actual_type: &Type,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        match actual_type {
            Type::Hash(Some(actual_key), Some(actual_value)) => {
                Self::rbs_return_type_structurally_matches_cached(
                    key_type,
                    actual_key,
                    receiver_type,
                    cache,
                ) && Self::rbs_return_type_structurally_matches_cached(
                    value_type,
                    actual_value,
                    receiver_type,
                    cache,
                )
            }
            Type::Record(fields) => fields.iter().all(|field| {
                let key = Self::record_key_type(&field.key);
                Self::rbs_return_type_structurally_matches_cached(
                    key_type,
                    &key,
                    receiver_type,
                    cache,
                ) && Self::rbs_return_type_structurally_matches_cached(
                    value_type,
                    &field.value,
                    receiver_type,
                    cache,
                )
            }),
            _ => Self::rbs_hash_type_matches(key_type, value_type, actual_type, cache),
        }
    }

    fn rbs_return_record_type_matches(
        fields: &[rbs_ir::RbsRecordField],
        actual_type: &Type,
        receiver_type: &Type,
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
                        && Self::rbs_return_type_structurally_matches_cached(
                            &rbs_field.type_,
                            &field.value,
                            receiver_type,
                            cache,
                        )
                }
                None => !rbs_field.required,
            }
        })
    }

    fn rbs_return_named_class_type_matches(
        bare: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
        receiver_type: &Type,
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
            && args.iter().zip(actual_args.iter()).all(|(rbs, actual)| {
                Self::rbs_return_type_structurally_matches_cached(rbs, actual, receiver_type, cache)
            })
    }
}
