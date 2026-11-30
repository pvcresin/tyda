//! Type arguments of classes and their ancestors.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn extract_type_args(ty: &Type) -> Vec<Type> {
        match ty {
            Type::Array(Some(inner)) => vec![*inner.clone()],
            Type::Tuple(elems) => {
                let elem_ty = if elems
                    .iter()
                    .all(|elem| matches!(elem, Type::Array(_) | Type::Tuple(_)))
                {
                    Self::union_preserving_array_variants(elems.clone())
                } else {
                    Type::from_type_vec(elems.clone())
                };
                vec![elem_ty]
            }
            Type::Hash(Some(k), Some(v)) => vec![*k.clone(), *v.clone()],
            Type::Record(fields) => {
                let key_types: Vec<Type> = fields
                    .iter()
                    .map(|field| match &field.key {
                        RecordKey::Symbol(name) => Type::LiteralSymbol(Sym::new(name)),
                        RecordKey::String(name) => Type::LiteralString(name.clone()),
                    })
                    .collect();
                let value_types: Vec<Type> =
                    fields.iter().map(|field| field.value.clone()).collect();
                let key_type = Type::from_type_vec_preserve_untyped(key_types);
                let val_type = Type::from_type_vec(value_types);
                vec![key_type, val_type]
            }
            Type::Generic { args, .. } => args.to_vec(),
            _ => Vec::new(),
        }
    }

    pub(in crate::inference) fn class_type_vars_for_method_owner(
        &self,
        receiver_class: &str,
        receiver_type: &Type,
        owner_class: &str,
    ) -> HashMap<String, Type> {
        let receiver_type_args = Self::extract_type_args(receiver_type);
        let receiver_vars = self.class_type_vars_from_args(receiver_class, &receiver_type_args);
        self.class_type_vars_for_ancestor_owner(
            receiver_class,
            owner_class,
            &receiver_vars,
            &mut HashSet::new(),
        )
        .unwrap_or(receiver_vars)
    }

    pub(in crate::inference) fn class_type_vars_for_ancestor_owner(
        &self,
        current_class: &str,
        owner_class: &str,
        current_vars: &HashMap<String, Type>,
        seen: &mut HashSet<String>,
    ) -> Option<HashMap<String, Type>> {
        let current_class = Self::class_type_base_name(current_class).trim_scope_prefix();
        let owner_class = Self::class_type_base_name(owner_class).trim_scope_prefix();
        if current_class == owner_class {
            return Some(current_vars.clone());
        }
        if !seen.insert(current_class.to_string()) {
            return None;
        }

        let data = self.registry.class_data_for(current_class)?;
        let mixin_edges: Vec<(String, Vec<rbs_ir::RbsType>)> = data
            .mixins
            .iter()
            .map(|mixin| {
                (
                    mixin.module_name.as_ref().to_string(),
                    mixin.type_args.clone(),
                )
            })
            .collect();
        let required_ancestor_edges: Vec<(String, Vec<rbs_ir::RbsType>)> = data
            .cold()
            .required_ancestors
            .iter()
            .map(|ancestor| {
                let type_args = data
                    .cold()
                    .required_ancestor_type_args
                    .iter()
                    .find(|(name, _)| name == ancestor)
                    .map(|(_, args)| args.clone())
                    .unwrap_or_default();
                (ancestor.as_ref().to_string(), type_args)
            })
            .collect();
        let superclass_edge = self
            .registry
            .get_superclass(current_class)
            .map(|superclass| {
                (
                    superclass.to_string(),
                    data.cold().superclass_type_args.clone(),
                )
            });

        for (mixin_name, type_args) in mixin_edges {
            let edge_vars =
                self.class_type_vars_for_ancestor_edge(&mixin_name, &type_args, current_vars);
            if let Some(vars) =
                self.class_type_vars_for_ancestor_owner(&mixin_name, owner_class, &edge_vars, seen)
            {
                return Some(vars);
            }
        }

        for (ancestor_name, type_args) in required_ancestor_edges {
            let edge_vars =
                self.class_type_vars_for_ancestor_edge(&ancestor_name, &type_args, current_vars);
            if let Some(vars) = self.class_type_vars_for_ancestor_owner(
                &ancestor_name,
                owner_class,
                &edge_vars,
                seen,
            ) {
                return Some(vars);
            }
        }

        if let Some((superclass, type_args)) = superclass_edge {
            let edge_vars =
                self.class_type_vars_for_ancestor_edge(&superclass, &type_args, current_vars);
            if let Some(vars) =
                self.class_type_vars_for_ancestor_owner(&superclass, owner_class, &edge_vars, seen)
            {
                return Some(vars);
            }
        }

        None
    }

    fn class_type_vars_for_ancestor_edge(
        &self,
        ancestor_class: &str,
        edge_type_args: &[rbs_ir::RbsType],
        current_vars: &HashMap<String, Type>,
    ) -> HashMap<String, Type> {
        let resolved_args: Vec<Type> = edge_type_args
            .iter()
            .map(|arg| {
                Self::substitute_rbs_return_type_vars(
                    arg,
                    current_vars,
                    &Type::Class(Sym::new(ancestor_class)),
                )
            })
            .collect();
        self.class_type_vars_from_args(ancestor_class, &resolved_args)
    }

    pub(in crate::inference) fn class_type_vars_from_args(
        &self,
        receiver_class: &str,
        receiver_type_args: &[Type],
    ) -> HashMap<String, Type> {
        self.class_type_param_pairs_from_args(receiver_class, receiver_type_args)
            .into_iter()
            .collect()
    }

    pub(in crate::inference) fn class_type_param_pairs_from_args(
        &self,
        receiver_class: &str,
        receiver_type_args: &[Type],
    ) -> Vec<(String, Type)> {
        let class_type_params = self.registry.get_class_type_params(receiver_class);
        let class_type_bounds = self.registry.get_class_type_param_bounds(receiver_class);
        let class_type_defaults = self.registry.get_class_type_param_defaults(receiver_class);
        let mut pairs = Vec::new();
        let mut resolved_vars = HashMap::new();
        let receiver_type = Type::Class(Sym::new(receiver_class));
        for (index, param) in class_type_params.iter().enumerate() {
            let ty = if let Some(arg) = receiver_type_args.get(index) {
                Some(arg.clone())
            } else if let Some((_, default_type)) = class_type_defaults
                .iter()
                .find(|(default_param, _)| default_param == param)
            {
                Some(default_type.clone())
            } else if let Some((_, bound_type)) = class_type_bounds
                .iter()
                .find(|(bound_param, _)| bound_param == param)
            {
                let resolved = Self::substitute_rbs_return_type_vars(
                    bound_type,
                    &resolved_vars,
                    &receiver_type,
                );
                (!matches!(resolved, Type::Untyped | Type::Top)).then_some(resolved)
            } else {
                None
            };
            if let Some(ty) = ty {
                resolved_vars.insert(param.clone(), ty.clone());
                pairs.push((param.clone(), ty));
            }
        }
        pairs
    }

    // rbs 4.1 renamed Enumerable/Array/Enumerator type params `Elem` → `E`.
    const ENUMERABLE_ELEM_TYPE_PARAM_NAMES: &'static [&'static str] = &["E", "Elem"];

    pub(in crate::inference) fn seed_enumerable_elem_type_var(
        receiver_class: &str,
        receiver_type_args: &[Type],
        vars: &mut HashMap<String, Type>,
    ) {
        if Self::enumerable_elem_type_var_bound(vars) {
            return;
        }
        let Some(elem_type) = receiver_type_args.first() else {
            return;
        };
        if matches!(
            receiver_class,
            "Enumerator" | "Enumerator::Lazy" | "Enumerator::Chain" | "Range" | "Set"
        ) {
            Self::insert_enumerable_elem_type_vars(vars, elem_type.clone());
        }
    }

    pub(in crate::inference) fn enumerable_elem_type_var_bound(
        vars: &HashMap<String, Type>,
    ) -> bool {
        Self::ENUMERABLE_ELEM_TYPE_PARAM_NAMES
            .iter()
            .any(|name| vars.contains_key(*name))
    }

    pub(in crate::inference) fn insert_enumerable_elem_type_vars(
        vars: &mut HashMap<String, Type>,
        elem_type: Type,
    ) {
        for name in Self::ENUMERABLE_ELEM_TYPE_PARAM_NAMES {
            vars.entry((*name).to_string())
                .or_insert_with(|| elem_type.clone());
        }
    }

    pub(in crate::inference) fn class_name_base(name: &str) -> &str {
        name.split_once('[').map(|(base, _)| base).unwrap_or(name)
    }
}
