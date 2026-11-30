//! Whether a class satisfies a declared RBS interface.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn rbs_named_declared_interface_type_matches(
        &self,
        interface_name: &str,
        actual_type: &Type,
    ) -> bool {
        self.rbs_named_declared_interface_type_matches_with_args(interface_name, &[], actual_type)
    }

    pub(in crate::inference) fn rbs_equality_interface_matches(interface_name: &str) -> bool {
        let short_name = interface_name
            .rsplit_once("::")
            .map_or(interface_name, |(_, tail)| tail);
        matches!(short_name, "_Equals" | "_Equal")
    }

    pub(in crate::inference) fn rbs_named_declared_interface_type_matches_with_args(
        &self,
        interface_name: &str,
        args: &[rbs_ir::RbsType],
        actual_type: &Type,
    ) -> bool {
        let short_name = interface_name
            .rsplit_once("::")
            .map_or(interface_name, |(_, tail)| tail);
        if !short_name.starts_with('_') {
            return false;
        }

        let Some(interface_data) = self.registry.class_data_for(interface_name) else {
            return false;
        };
        if !interface_data.is_module {
            return false;
        }

        let bindings = self.rbs_interface_type_bindings(
            interface_name,
            &interface_data.cold().class_type_params,
            args,
        );
        let required_methods = self.declared_interface_required_methods(interface_name, &bindings);
        if required_methods.is_empty() {
            return false;
        }

        let Some(actual_class) = self.type_to_class_name(actual_type) else {
            return false;
        };
        required_methods.iter().all(|required_method| {
            self.actual_class_satisfies_declared_interface_method(&actual_class, required_method)
        })
    }

    pub(in crate::inference) fn declared_interface_required_methods(
        &self,
        interface_name: &str,
        bindings: &HashMap<String, rbs_ir::RbsType>,
    ) -> Vec<MethodDef> {
        let mut methods = Vec::new();
        self.collect_declared_interface_required_methods(
            interface_name,
            bindings,
            &mut HashSet::new(),
            &mut methods,
        );
        methods
    }

    fn collect_declared_interface_required_methods(
        &self,
        interface_name: &str,
        bindings: &HashMap<String, rbs_ir::RbsType>,
        seen: &mut HashSet<String>,
        methods: &mut Vec<MethodDef>,
    ) {
        if !seen.insert(interface_name.to_string()) {
            return;
        }
        let Some(interface_data) = self.registry.class_data_for(interface_name) else {
            return;
        };

        for method in interface_data
            .methods
            .iter()
            .filter(|method| !method.is_singleton)
        {
            if methods.iter().any(|existing| existing.name == method.name) {
                continue;
            }
            let mut method = (**method).clone();
            if !method.rbs_method_types.is_empty() {
                method.rbs_method_types = Arc::new(
                    method
                        .rbs_method_types
                        .iter()
                        .map(|method_type| {
                            Self::substitute_rbs_interface_method_type_params(method_type, bindings)
                        })
                        .collect(),
                );
            }
            methods.push(method);
        }

        for mixin in interface_data
            .mixins
            .iter()
            .filter(|mixin| mixin.kind != MixinKind::Extend)
        {
            let parent_name = mixin.module_name.as_ref();
            let Some(parent_data) = self.registry.class_data_for(parent_name) else {
                continue;
            };
            let parent_args: Vec<rbs_ir::RbsType> = mixin
                .type_args
                .iter()
                .map(|arg| Self::substitute_rbs_interface_type_params(arg, bindings))
                .collect();
            let parent_bindings = self.rbs_interface_type_bindings(
                parent_name,
                &parent_data.cold().class_type_params,
                &parent_args,
            );
            self.collect_declared_interface_required_methods(
                parent_name,
                &parent_bindings,
                seen,
                methods,
            );
        }
    }

    fn actual_class_satisfies_declared_interface_method(
        &self,
        actual_class: &str,
        required_method: &MethodDef,
    ) -> bool {
        self.registry
            .resolve_method_call_owners(actual_class, &required_method.name, false)
            .into_iter()
            .any(|(owner, is_singleton)| {
                self.registry
                    .lookup_method_def(&owner, &required_method.name, is_singleton)
                    .is_some_and(|actual_method| {
                        self.actual_method_accepts_required_interface_method(
                            actual_class,
                            actual_method,
                            required_method,
                        )
                    })
            })
    }

    fn actual_method_accepts_required_interface_method(
        &self,
        actual_class: &str,
        actual_method: &MethodDef,
        required_method: &MethodDef,
    ) -> bool {
        let receiver_type = Type::Class(Sym::new(actual_class));
        if !actual_method.rbs_method_types.is_empty()
            && !required_method.rbs_method_types.is_empty()
        {
            let mut relation_cache = HashMap::new();
            return required_method.rbs_method_types.iter().all(|required_mt| {
                actual_method.rbs_method_types.iter().any(|actual_mt| {
                    self.rbs_method_type_accepts_interface_method_type(
                        actual_mt,
                        required_mt,
                        &receiver_type,
                        &mut relation_cache,
                    )
                })
            });
        }

        if required_method.rbs_method_types.is_empty() {
            let required_count = Self::method_def_required_positional_param_count(required_method);
            return Self::method_def_accepts_positional_arg_count(actual_method, required_count)
                && Self::method_def_accepts_interface_keyword_params(
                    actual_method,
                    &required_method.param_infos,
                );
        }

        required_method.rbs_method_types.iter().all(|method_type| {
            let min_count =
                Self::rbs_function_type_min_positional_arg_count(&method_type.function_type);
            if !Self::method_def_accepts_positional_arg_count(actual_method, min_count) {
                return false;
            }
            let accepts_positional = if let Some(max_count) =
                Self::rbs_function_type_max_positional_arg_count(&method_type.function_type)
            {
                Self::method_def_accepts_positional_arg_count(actual_method, max_count)
            } else {
                Self::method_def_has_rest_positional(actual_method)
            };
            accepts_positional
                && Self::method_def_accepts_interface_function_keywords(
                    actual_method,
                    &method_type.function_type,
                )
                && self.method_def_return_matches_interface_return(
                    actual_class,
                    actual_method,
                    &method_type.function_type.return_type,
                )
        })
    }

    fn rbs_method_type_accepts_interface_method_type(
        &self,
        actual_mt: &rbs_ir::MethodType,
        interface_mt: &rbs_ir::MethodType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        Self::rbs_function_type_accepts_interface_function_with_types(
            &actual_mt.function_type,
            &interface_mt.function_type,
            receiver_type,
            cache,
        ) && Self::rbs_block_type_accepts_interface_block_type(
            actual_mt.block.as_deref(),
            interface_mt.block.as_deref(),
            receiver_type,
            cache,
        ) && {
            let type_vars = HashMap::new();
            let actual_return = Self::substitute_rbs_return_type_vars(
                &actual_mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            self.rbs_interface_return_type_matches_actual_return(
                &interface_mt.function_type.return_type,
                &actual_return,
                receiver_type,
                cache,
            )
        }
    }

    fn rbs_block_type_accepts_interface_block_type(
        actual_block: Option<&rbs_ir::BlockType>,
        interface_block: Option<&rbs_ir::BlockType>,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        match (actual_block, interface_block) {
            (None, None) => true,
            (Some(actual), None) => !actual.required,
            (None, Some(_)) => false,
            (Some(actual), Some(interface)) => {
                if actual.required && !interface.required {
                    return false;
                }
                Self::rbs_block_function_accepts_interface_block_function(
                    &actual.function_type,
                    &interface.function_type,
                    receiver_type,
                    cache,
                )
            }
        }
    }

    fn rbs_block_function_accepts_interface_block_function(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        for count in Self::rbs_function_type_representative_arg_counts(actual_ft) {
            if !Self::rbs_function_type_accepts_positional_arg_count(interface_ft, count) {
                return false;
            }
            for index in 0..count {
                let Some(actual_param) =
                    Self::rbs_positional_param_type_for_arg(actual_ft, count, index)
                else {
                    return false;
                };
                let Some(interface_param) =
                    Self::rbs_positional_param_type_for_arg(interface_ft, count, index)
                else {
                    return false;
                };
                if !Self::rbs_param_type_accepts_interface_param_type(
                    interface_param,
                    actual_param,
                    receiver_type,
                    cache,
                ) {
                    return false;
                }
            }
        }

        Self::rbs_block_keywords_fit_interface_block_keywords(
            actual_ft,
            interface_ft,
            receiver_type,
            cache,
        ) && Self::rbs_block_return_type_accepts_interface_block_return_type(
            actual_ft,
            interface_ft,
            receiver_type,
            cache,
        )
    }

    fn rbs_block_keywords_fit_interface_block_keywords(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        for (keyword, actual_param) in actual_ft
            .required_keywords
            .iter()
            .chain(actual_ft.optional_keywords.iter())
        {
            let Some(interface_param) =
                Self::rbs_function_type_keyword_param(interface_ft, keyword)
            else {
                return false;
            };
            if !Self::rbs_param_type_accepts_interface_param_type(
                &interface_param.type_,
                &actual_param.type_,
                receiver_type,
                cache,
            ) {
                return false;
            }
        }
        for (keyword, interface_param) in &interface_ft.required_keywords {
            let Some(actual_param) = Self::rbs_function_type_keyword_param(actual_ft, keyword)
            else {
                return false;
            };
            if !Self::rbs_param_type_accepts_interface_param_type(
                &interface_param.type_,
                &actual_param.type_,
                receiver_type,
                cache,
            ) {
                return false;
            }
        }
        if let Some(actual_rest) = &actual_ft.rest_keywords {
            let Some(interface_rest) = &interface_ft.rest_keywords else {
                return false;
            };
            if !Self::rbs_param_type_accepts_interface_param_type(
                &interface_rest.type_,
                &actual_rest.type_,
                receiver_type,
                cache,
            ) {
                return false;
            }
        }
        true
    }

    fn rbs_block_return_type_accepts_interface_block_return_type(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        if matches!(
            actual_ft.return_type,
            rbs_ir::RbsType::Void | rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top
        ) {
            return true;
        }
        Self::rbs_param_type_accepts_interface_param_type(
            &actual_ft.return_type,
            &interface_ft.return_type,
            receiver_type,
            cache,
        )
    }

    fn rbs_function_type_accepts_interface_function_with_types(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        Self::rbs_function_type_accepts_interface_positional_types(
            actual_ft,
            interface_ft,
            receiver_type,
            cache,
        ) && Self::rbs_function_type_accepts_interface_keyword_types(
            actual_ft,
            interface_ft,
            receiver_type,
            cache,
        )
    }

    fn rbs_function_type_accepts_interface_positional_types(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        for count in Self::rbs_function_type_representative_arg_counts(interface_ft) {
            if !Self::rbs_function_type_accepts_positional_arg_count(actual_ft, count) {
                return false;
            }
            for index in 0..count {
                let Some(interface_param) =
                    Self::rbs_positional_param_type_for_arg(interface_ft, count, index)
                else {
                    return false;
                };
                let Some(actual_param) =
                    Self::rbs_positional_param_type_for_arg(actual_ft, count, index)
                else {
                    return false;
                };
                if !Self::rbs_param_type_accepts_interface_param_type(
                    actual_param,
                    interface_param,
                    receiver_type,
                    cache,
                ) {
                    return false;
                }
            }
        }
        true
    }

    pub(in crate::inference) fn rbs_function_type_representative_arg_counts(
        ft: &rbs_ir::FunctionType,
    ) -> Vec<usize> {
        let min = Self::rbs_function_type_min_positional_arg_count(ft);
        let mut counts = vec![min];
        let max = Self::rbs_function_type_max_positional_arg_count(ft).unwrap_or(min + 1);
        if max != min {
            counts.push(max);
        }
        counts
    }

    fn rbs_function_type_accepts_interface_keyword_types(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        let interface_required: HashSet<&str> = interface_ft
            .required_keywords
            .iter()
            .map(|(keyword, _)| keyword.as_str())
            .collect();
        if actual_ft
            .required_keywords
            .iter()
            .map(|(keyword, _)| keyword.as_str())
            .any(|keyword| !interface_required.contains(keyword))
        {
            return false;
        }

        for (keyword, interface_param) in interface_ft
            .required_keywords
            .iter()
            .chain(interface_ft.optional_keywords.iter())
        {
            let Some(actual_param) = Self::rbs_function_type_keyword_param(actual_ft, keyword)
            else {
                return false;
            };
            if !Self::rbs_param_type_accepts_interface_param_type(
                &actual_param.type_,
                &interface_param.type_,
                receiver_type,
                cache,
            ) {
                return false;
            }
        }

        if let Some(interface_rest) = &interface_ft.rest_keywords {
            let Some(actual_rest) = &actual_ft.rest_keywords else {
                return false;
            };
            if !Self::rbs_param_type_accepts_interface_param_type(
                &actual_rest.type_,
                &interface_rest.type_,
                receiver_type,
                cache,
            ) {
                return false;
            }
        }

        let actual_has_rest = actual_ft.rest_keywords.is_some();
        actual_has_rest
            || interface_ft
                .required_keywords
                .iter()
                .chain(interface_ft.optional_keywords.iter())
                .map(|(keyword, _)| keyword.as_str())
                .all(|keyword| {
                    actual_ft
                        .required_keywords
                        .iter()
                        .chain(actual_ft.optional_keywords.iter())
                        .any(|(actual_keyword, _)| actual_keyword == keyword)
                })
    }

    pub(in crate::inference) fn rbs_function_type_keyword_param<'ft>(
        ft: &'ft rbs_ir::FunctionType,
        keyword: &str,
    ) -> Option<&'ft rbs_ir::FunctionParam> {
        ft.required_keywords
            .iter()
            .chain(ft.optional_keywords.iter())
            .find_map(|(name, param)| (name == keyword).then_some(param))
            .or(ft.rest_keywords.as_deref())
    }

    fn rbs_param_type_accepts_interface_param_type(
        actual_param: &rbs_ir::RbsType,
        interface_param: &rbs_ir::RbsType,
        receiver_type: &Type,
        cache: &mut RbsRelationCache,
    ) -> bool {
        let type_vars = HashMap::new();
        let interface_ty =
            Self::substitute_rbs_return_type_vars(interface_param, &type_vars, receiver_type);
        Self::rbs_param_type_structurally_matches_cached(
            actual_param,
            &interface_ty,
            receiver_type,
            cache,
        )
    }

    fn method_def_required_positional_param_count(method: &MethodDef) -> usize {
        method
            .param_infos
            .iter()
            .filter(|param| matches!(param.kind, ParamKind::Required))
            .count()
    }

    fn method_def_accepts_positional_arg_count(method: &MethodDef, count: usize) -> bool {
        if !method.rbs_method_types.is_empty() {
            return method.rbs_method_types.iter().any(|method_type| {
                Self::rbs_function_type_accepts_positional_arg_count(
                    &method_type.function_type,
                    count,
                )
            });
        }

        let required = Self::method_def_required_positional_param_count(method);
        let optional = method
            .param_infos
            .iter()
            .filter(|param| matches!(param.kind, ParamKind::Optional))
            .count();
        let has_rest = Self::method_def_has_rest_positional(method);
        count >= required && (has_rest || count <= required + optional)
    }

    fn method_def_has_rest_positional(method: &MethodDef) -> bool {
        if !method.rbs_method_types.is_empty() {
            return method
                .rbs_method_types
                .iter()
                .any(|method_type| method_type.function_type.rest_positionals.is_some());
        }
        method
            .param_infos
            .iter()
            .any(|param| matches!(param.kind, ParamKind::Rest))
    }

    fn method_def_accepts_interface_function_keywords(
        method: &MethodDef,
        interface_ft: &rbs_ir::FunctionType,
    ) -> bool {
        if !method.rbs_method_types.is_empty() {
            return method.rbs_method_types.iter().any(|method_type| {
                Self::rbs_function_type_accepts_interface_keywords(
                    &method_type.function_type,
                    interface_ft,
                )
            });
        }

        let interface_keywords = Self::rbs_function_type_keyword_param_infos(interface_ft);
        Self::method_def_accepts_interface_keyword_params(method, &interface_keywords)
    }

    fn method_def_accepts_interface_keyword_params(
        method: &MethodDef,
        interface_params: &[ParamInfo],
    ) -> bool {
        let has_rest = method
            .param_infos
            .iter()
            .any(|param| matches!(param.kind, ParamKind::DoubleRest));
        let interface_required: HashSet<&str> = interface_params
            .iter()
            .filter(|param| matches!(param.kind, ParamKind::KeywordRequired))
            .map(|param| param.name.as_str())
            .collect();
        let interface_keywords: HashSet<&str> = interface_params
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::KeywordRequired | ParamKind::KeywordOptional
                )
            })
            .map(|param| param.name.as_str())
            .collect();
        let interface_has_rest = interface_params
            .iter()
            .any(|param| matches!(param.kind, ParamKind::DoubleRest));

        if method
            .param_infos
            .iter()
            .filter(|param| matches!(param.kind, ParamKind::KeywordRequired))
            .any(|param| !interface_required.contains(param.name.as_str()))
        {
            return false;
        }
        if !has_rest
            && interface_keywords.iter().any(|keyword| {
                !method.param_infos.iter().any(|param| {
                    param.name == *keyword
                        && matches!(
                            param.kind,
                            ParamKind::KeywordRequired | ParamKind::KeywordOptional
                        )
                })
            })
        {
            return false;
        }
        !interface_has_rest || has_rest
    }

    fn rbs_function_type_accepts_interface_keywords(
        actual_ft: &rbs_ir::FunctionType,
        interface_ft: &rbs_ir::FunctionType,
    ) -> bool {
        let interface_required: HashSet<&str> = interface_ft
            .required_keywords
            .iter()
            .map(|(keyword, _)| keyword.as_str())
            .collect();
        if actual_ft
            .required_keywords
            .iter()
            .map(|(keyword, _)| keyword.as_str())
            .any(|keyword| !interface_required.contains(keyword))
        {
            return false;
        }

        let actual_has_rest = actual_ft.rest_keywords.is_some();
        if !actual_has_rest {
            let actual_keywords: HashSet<&str> = actual_ft
                .required_keywords
                .iter()
                .chain(actual_ft.optional_keywords.iter())
                .map(|(keyword, _)| keyword.as_str())
                .collect();
            if interface_ft
                .required_keywords
                .iter()
                .chain(interface_ft.optional_keywords.iter())
                .map(|(keyword, _)| keyword.as_str())
                .any(|keyword| !actual_keywords.contains(keyword))
            {
                return false;
            }
        }

        interface_ft.rest_keywords.is_none() || actual_has_rest
    }

    fn rbs_function_type_keyword_param_infos(ft: &rbs_ir::FunctionType) -> Vec<ParamInfo> {
        ft.required_keywords
            .iter()
            .map(|(name, _)| ParamInfo {
                name: name.to_string(),
                kind: ParamKind::KeywordRequired,
                default_type: None,
            })
            .chain(ft.optional_keywords.iter().map(|(name, _)| ParamInfo {
                name: name.to_string(),
                kind: ParamKind::KeywordOptional,
                default_type: None,
            }))
            .chain(ft.rest_keywords.iter().map(|param| ParamInfo {
                name: param.name.map(String::from).unwrap_or_default(),
                kind: ParamKind::DoubleRest,
                default_type: None,
            }))
            .collect()
    }

    fn method_def_return_matches_interface_return(
        &self,
        actual_class: &str,
        method: &MethodDef,
        interface_return: &rbs_ir::RbsType,
    ) -> bool {
        let receiver_type = Type::Class(Sym::new(actual_class));
        let mut relation_cache = HashMap::new();
        if !method.rbs_method_types.is_empty() {
            let type_vars = HashMap::new();
            return method.rbs_method_types.iter().any(|method_type| {
                let actual_return = Self::substitute_rbs_return_type_vars(
                    &method_type.function_type.return_type,
                    &type_vars,
                    &receiver_type,
                );
                self.rbs_interface_return_type_matches_actual_return(
                    interface_return,
                    &actual_return,
                    &receiver_type,
                    &mut relation_cache,
                )
            });
        }

        self.rbs_interface_return_type_matches_actual_return(
            interface_return,
            &method.raw_return_type,
            &receiver_type,
            &mut relation_cache,
        )
    }

    fn rbs_interface_return_type_matches_actual_return(
        &self,
        interface_return: &rbs_ir::RbsType,
        actual_return: &Type,
        receiver_type: &Type,
        relation_cache: &mut RbsRelationCache,
    ) -> bool {
        if matches!(
            interface_return,
            rbs_ir::RbsType::Void | rbs_ir::RbsType::Untyped | rbs_ir::RbsType::Top
        ) {
            return true;
        }
        Self::rbs_return_type_structurally_matches_cached(
            interface_return,
            actual_return,
            receiver_type,
            relation_cache,
        ) || self.rbs_type_matches_registry_relations_cached(
            interface_return,
            actual_return,
            receiver_type,
            relation_cache,
        )
    }

    fn rbs_function_type_min_positional_arg_count(ft: &rbs_ir::FunctionType) -> usize {
        ft.required_positionals.len() + ft.trailing_positionals.len()
    }

    fn rbs_function_type_max_positional_arg_count(ft: &rbs_ir::FunctionType) -> Option<usize> {
        if ft.rest_positionals.is_some() {
            None
        } else {
            Some(
                ft.required_positionals.len()
                    + ft.optional_positionals.len()
                    + ft.trailing_positionals.len(),
            )
        }
    }
}
