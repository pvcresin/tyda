//! `is_a?` / `kind_of?` style class tests.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(crate) fn resolve_type_alias_or_class(&self, name: &str, class_context: &str) -> Type {
        let lookup = self.constants.get(name).cloned().or_else(|| {
            Self::scoped_constant_candidates(name, class_context)
                .into_iter()
                .find_map(|candidate| self.constants.get(&candidate).cloned())
        });
        if let Some(ty) = lookup
            && matches!(
                ty,
                Type::Integer
                    | Type::Float
                    | Type::String
                    | Type::Symbol
                    | Type::Nil
                    | Type::True
                    | Type::False
                    | Type::Bool
                    | Type::Class(_)
                    | Type::Generic { .. }
            )
        {
            return ty;
        }
        Self::class_name_to_type(name)
    }

    pub(crate) fn class_name_to_type(name: &str) -> Type {
        match name {
            "Integer" => Type::Integer,
            "Float" => Type::Float,
            "String" => Type::String,
            "Symbol" => Type::Symbol,
            "NilClass" => Type::Nil,
            "TrueClass" => Type::True,
            "FalseClass" => Type::False,
            _ => Type::Class(Sym::new(name)),
        }
    }

    pub(in crate::inference) fn narrow_type_by_kind_of(
        &mut self,
        current: &Type,
        target_name: &str,
    ) -> Option<Type> {
        let target_is_module = self.kind_of_target_is_module(target_name);
        match current {
            Type::Union(parts) => {
                let mut filtered = Vec::new();
                for part in parts {
                    if let Some(narrowed) =
                        self.narrow_kind_of_member(part, target_name, target_is_module)
                    {
                        filtered.push(narrowed);
                    }
                }
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            _ => self.narrow_kind_of_member(current, target_name, target_is_module),
        }
    }

    fn narrow_kind_of_member(
        &mut self,
        current: &Type,
        target_name: &str,
        target_is_module: bool,
    ) -> Option<Type> {
        if !target_is_module
            && (matches!(current, Type::Untyped | Type::Top | Type::Todo)
                || Self::contains_unresolved_ref(current))
        {
            return Some(Self::class_name_to_type(target_name));
        }

        if self.type_matches_kind_of_target(current, target_name) {
            return Some(current.clone());
        }

        if !target_is_module && let Some(current_class) = self.type_to_class_name(current) {
            match self.class_kind_of_target_relation(target_name, &current_class) {
                Some(true) => return Some(Self::class_name_to_type(target_name)),
                None if self.class_superclass_chain_has_unknown(target_name) => {
                    return Some(Type::Untyped);
                }
                Some(false) | None => {}
            }
        }

        self.type_may_match_kind_of_target_with_unknown_ancestry(current, target_name)
            .then(|| current.clone())
    }

    pub(in crate::inference) fn narrow_type_by_kind_of_filter(
        &mut self,
        current: &Type,
        target_name: &str,
    ) -> Option<Type> {
        match current {
            Type::Union(parts) => {
                let filtered: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| self.narrow_single_type_by_kind_of_filter(part, target_name))
                    .collect();
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            Type::Untyped | Type::Top => Some(current.clone()),
            _ => self.narrow_single_type_by_kind_of_filter(current, target_name),
        }
    }

    fn narrow_single_type_by_kind_of_filter(
        &mut self,
        current: &Type,
        target_name: &str,
    ) -> Option<Type> {
        if matches!(current, Type::Bool) {
            return match target_name {
                "TrueClass" => Some(Type::True),
                "FalseClass" => Some(Type::False),
                _ => None,
            };
        }
        if self.type_matches_kind_of_target(current, target_name) {
            return Some(current.clone());
        }
        if self.kind_of_target_is_module(target_name) {
            return None;
        }
        let current_class = self.type_to_class_name(current)?;
        if self.class_is_or_subclass_of_target(target_name, &current_class, &mut HashSet::new()) {
            return Some(Self::class_name_to_type(target_name));
        }
        None
    }

    fn kind_of_target_is_module(&mut self, target_name: &str) -> bool {
        self.ensure_external_class(target_name);
        self.registry
            .class_data_for(target_name)
            .is_some_and(|data| data.is_module)
    }

    pub(in crate::inference) fn type_matches_kind_of_target(
        &mut self,
        ty: &Type,
        target_name: &str,
    ) -> bool {
        match ty {
            Type::Untyped | Type::Top => true,
            Type::Singleton(owner) => {
                self.singleton_object_matches_kind_of_target(owner, target_name)
            }
            _ => self.type_to_class_name(ty).is_some_and(|class_name| {
                self.class_matches_kind_of_target(&class_name, target_name)
            }),
        }
    }

    fn type_may_match_kind_of_target_with_unknown_ancestry(
        &mut self,
        ty: &Type,
        target_name: &str,
    ) -> bool {
        if matches!(
            ty,
            Type::Untyped | Type::Top | Type::Todo | Type::ParamRef(_)
        ) {
            return true;
        }
        if let Type::Union(parts) = ty {
            return parts.iter().any(|part| {
                self.type_may_match_kind_of_target_with_unknown_ancestry(part, target_name)
            });
        }
        if Self::contains_unresolved_ref(ty) {
            return true;
        }
        let contains_untyped = Self::type_contains_untyped(ty);
        let Some(class_name) = self.type_to_class_name(ty) else {
            return contains_untyped;
        };
        self.ensure_external_class(target_name);
        if self
            .registry
            .class_data_for(target_name)
            .is_some_and(|data| data.is_module)
        {
            !self.class_module_ancestry_is_complete(&class_name)
        } else if contains_untyped {
            !matches!(
                (
                    self.class_kind_of_target_relation(&class_name, target_name),
                    self.class_kind_of_target_relation(target_name, &class_name),
                ),
                (Some(false), Some(false))
            )
        } else {
            self.class_superclass_chain_has_unknown(&class_name)
                || self.class_superclass_chain_has_unknown(target_name)
        }
    }

    pub(in crate::inference) fn class_kind_of_target_relation(
        &mut self,
        class_name: &str,
        target_name: &str,
    ) -> Option<bool> {
        if class_name == target_name {
            return Some(true);
        }
        self.ensure_external_class(class_name);
        self.ensure_external_class(target_name);
        let target_data = self.registry.class_data_for(target_name)?;
        let target_is_module = target_data.is_module;
        if target_is_module {
            if self.class_includes_module_target(class_name, target_name, &mut HashSet::new()) {
                return Some(true);
            }
            return self
                .class_module_ancestry_is_complete(class_name)
                .then_some(false);
        }

        let mut current = class_name.to_string();
        let mut seen = HashSet::new();
        loop {
            if current == target_name {
                return Some(true);
            }
            if !seen.insert(current.clone()) {
                return None;
            }
            self.ensure_external_class(&current);
            let data = self.registry.class_data_for(&current)?;
            if data.superclass_is_unknown {
                return None;
            }
            match self.registry.get_superclass(&current).map(str::to_string) {
                Some(superclass) => current = superclass,
                None => return Some(false),
            }
        }
    }

    fn class_module_ancestry_is_complete(&mut self, class_name: &str) -> bool {
        let mut current = class_name.to_string();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                return false;
            }
            self.ensure_external_class(&current);
            let Some(data) = self.registry.class_data_for(&current) else {
                return false;
            };
            let superclass_is_unknown = data.superclass_is_unknown;
            let mixins = data.mixins.clone();
            if superclass_is_unknown
                || mixins
                    .iter()
                    .filter(|mixin| mixin.kind != MixinKind::Extend)
                    .any(|mixin| {
                        !self.module_inclusion_graph_is_complete(
                            &mixin.module_name,
                            &mut HashSet::new(),
                        )
                    })
            {
                return false;
            }
            match self.registry.get_superclass(&current).map(str::to_string) {
                Some(superclass) => current = superclass,
                None => return true,
            }
        }
    }

    fn class_superclass_chain_has_unknown(&mut self, class_name: &str) -> bool {
        let mut current = class_name.to_string();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                return true;
            }
            self.ensure_external_class(&current);
            let Some(data) = self.registry.class_data_for(&current) else {
                return false;
            };
            if data.superclass_is_unknown {
                return true;
            }
            match self.registry.get_superclass(&current).map(str::to_string) {
                Some(superclass) => current = superclass,
                None => return false,
            }
        }
    }

    fn module_inclusion_graph_is_complete(
        &mut self,
        module_name: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(module_name.to_string()) {
            return true;
        }
        self.ensure_external_class(module_name);
        let Some(data) = self.registry.class_data_for(module_name) else {
            return false;
        };
        let is_module = data.is_module;
        let superclass_is_unknown = data.superclass_is_unknown;
        let mixins = data.mixins.clone();
        if !is_module || superclass_is_unknown {
            return false;
        }
        mixins
            .iter()
            .filter(|mixin| mixin.kind != MixinKind::Extend)
            .all(|mixin| self.module_inclusion_graph_is_complete(&mixin.module_name, seen))
    }

    fn singleton_object_matches_kind_of_target(&mut self, owner: &str, target_name: &str) -> bool {
        self.ensure_class_available(owner);
        let object_class = if self
            .registry
            .class_data_for(owner)
            .is_some_and(|data| data.is_module)
        {
            "Module"
        } else {
            "Class"
        };
        self.class_matches_kind_of_target(object_class, target_name)
    }

    pub(in crate::inference) fn class_matches_kind_of_target(
        &mut self,
        class_name: &str,
        target_name: &str,
    ) -> bool {
        self.ensure_external_class(class_name);
        self.ensure_external_class(target_name);

        if class_name == target_name {
            return true;
        }

        if self
            .registry
            .class_data_for(target_name)
            .is_some_and(|data| data.is_module)
        {
            return self.class_includes_module_target(class_name, target_name, &mut HashSet::new());
        }

        self.class_is_or_subclass_of_target(class_name, target_name, &mut HashSet::new())
    }

    pub(in crate::inference) fn class_is_or_subclass_of_target(
        &mut self,
        class_name: &str,
        target_name: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(class_name.to_string()) {
            return false;
        }
        self.ensure_external_class(class_name);
        if class_name == target_name {
            return true;
        }
        self.registry
            .get_superclass(class_name)
            .map(str::to_string)
            .is_some_and(|superclass| {
                self.class_is_or_subclass_of_target(&superclass, target_name, seen)
            })
    }

    fn class_includes_module_target(
        &mut self,
        class_name: &str,
        target_module: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(class_name.to_string()) {
            return false;
        }
        self.ensure_external_class(class_name);
        let Some(data) = self.registry.class_data_for(class_name) else {
            return false;
        };

        let mixins = data.mixins.clone();
        let superclass = self.registry.get_superclass(class_name).map(str::to_string);
        for mixin in mixins {
            if mixin.kind == MixinKind::Extend {
                continue;
            }
            if mixin.module_name.as_ref() == target_module
                || self.module_includes_module_target(&mixin.module_name, target_module, seen)
            {
                return true;
            }
        }

        superclass.is_some_and(|superclass| {
            self.class_includes_module_target(&superclass, target_module, seen)
        })
    }

    fn module_includes_module_target(
        &mut self,
        module_name: &str,
        target_module: &str,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(module_name.to_string()) {
            return false;
        }
        self.ensure_external_class(module_name);
        if module_name == target_module {
            return true;
        }
        let Some(data) = self.registry.class_data_for(module_name) else {
            return false;
        };
        let mixins = data.mixins.clone();
        mixins.iter().any(|mixin| {
            mixin.kind != MixinKind::Extend
                && (mixin.module_name.as_ref() == target_module
                    || self.module_includes_module_target(&mixin.module_name, target_module, seen))
        })
    }
}
