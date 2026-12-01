//! Whether source code overrides a core method.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn instance_method_has_source_override(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> bool {
        self.registry
            .lookup_method_def(class_name, method_name, false)
            .is_some_and(|method| !method.origin.is_rbs_file_source())
            || self
                .registry
                .resolve_instance_method_call_owners(class_name, method_name)
                .iter()
                .filter_map(|owner| self.registry.lookup_method_def(owner, method_name, false))
                .any(|method| !method.origin.is_rbs_file_source())
            || self.external_method_call_has_user_source_definition(class_name, method_name, false)
    }

    pub(in crate::inference) fn type_has_source_instance_method_override(
        &self,
        ty: &Type,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        match ty {
            Type::Union(parts) => parts.iter().any(|part| {
                self.type_has_source_instance_method_override(part, method_name, scope)
            }),
            Type::Untyped | Type::Top | Type::Todo | Type::Singleton(_) => true,
            _ => self.type_to_class_name(ty).is_some_and(|class_name| {
                self.instance_method_has_source_override(&class_name, method_name)
                    || self.active_refinement_overrides_instance_method(
                        &class_name,
                        method_name,
                        scope,
                    )
            }),
        }
    }

    /// Whether source code defines the method a call on `ty` reaches, or may define it in a
    /// class body this file has not seen. RBS overloads describe the call only when it does not.
    pub(in crate::inference) fn type_may_have_source_method(
        &self,
        ty: &Type,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        match ty {
            Type::Union(parts) => parts
                .iter()
                .any(|part| self.type_may_have_source_method(part, method_name, scope)),
            Type::Singleton(class_name) => {
                self.singleton_method_has_source_override(class_name.as_str(), method_name)
                    || self.other_file_class_may_define(class_name.as_str(), method_name, true)
            }
            _ => {
                self.type_has_source_instance_method_override(ty, method_name, scope)
                    || self.type_to_class_name(ty).is_some_and(|name| {
                        self.other_file_class_may_define(&name, method_name, false)
                    })
            }
        }
    }

    /// Another file declares `class_name` and its body is not merged here yet. A method the
    /// class has only from an owner every class shares may be defined in that body.
    fn other_file_class_may_define(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        self.is_other_source_namespace(class_name)
            && !self
                .registry
                .class_data_for(class_name)
                .is_some_and(|data| data.user_defined)
            && self
                .registry
                .resolve_method_call_owners(class_name, method_name, is_singleton)
                .first()
                .is_none_or(|(owner, _)| Self::every_class_has_owner(owner.as_str()))
    }

    pub(in crate::inference) fn type_has_known_source_instance_method_override(
        &self,
        ty: &Type,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        match ty {
            Type::Union(parts) => parts.iter().any(|part| {
                self.type_has_known_source_instance_method_override(part, method_name, scope)
            }),
            Type::Untyped | Type::Top | Type::Todo | Type::ParamRef(_) => false,
            _ => self.type_has_source_instance_method_override(ty, method_name, scope),
        }
    }

    pub(in crate::inference) fn type_has_unknown_class_member(ty: &Type) -> bool {
        matches!(ty, Type::Untyped | Type::Top | Type::Todo) || Self::contains_unresolved_ref(ty)
    }

    pub(in crate::inference) fn unknown_receiver_method_may_be_overridden(
        &self,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        self.source_method_name_is_defined(method_name)
            || self.external_method_call_has_user_source_definition("Object", method_name, false)
            || self.active_refinement_overrides_instance_method("Object", method_name, scope)
            || scope.active_refinements.iter().any(|owner| {
                self.refinement_methods
                    .get(owner)
                    .is_some_and(|methods| methods.contains_key(method_name))
            })
    }

    pub(in crate::inference) fn singleton_method_has_source_override(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> bool {
        self.registry
            .lookup_method_def(class_name, method_name, true)
            .is_some_and(|method| !method.origin.is_rbs_file_source())
            || self
                .registry
                .resolve_method_call_owners(class_name, method_name, true)
                .iter()
                .filter_map(|(owner, is_singleton)| {
                    self.registry
                        .lookup_method_def(owner, method_name, *is_singleton)
                })
                .any(|method| !method.origin.is_rbs_file_source())
            || self.external_method_call_has_user_source_definition(class_name, method_name, true)
    }

    pub(in crate::inference) fn source_method_name_is_defined(&self, method_name: &str) -> bool {
        let method_name = Sym::new(method_name);
        self.registry
            .file_contribution_method_names()
            .contains(&method_name)
            || self.external_rbs.is_some_and(|external| {
                external
                    .file_contribution_method_names()
                    .contains(&method_name)
            })
    }
}
