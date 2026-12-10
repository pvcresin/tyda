//! Instance, class, and global variable types.

use super::*;

impl<'a> InferenceEngine<'a> {
    /// An ivar holding the writing method's parameter means something else in a reading method,
    /// where the same index or name refers to that method's own parameter.
    pub(in crate::inference) fn ivar_value_names_writer_param(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_) | Type::KeywordParamRef(_) => true,
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => Self::ivar_value_names_writer_param(inner),
            Type::Union(parts) => parts.iter().any(Self::ivar_value_names_writer_param),
            _ => false,
        }
    }

    pub(in crate::inference) fn record_class_variable(
        &mut self,
        class_name: &str,
        name: &str,
        ty: Type,
    ) {
        let class_name = self
            .cvar_owner_override
            .clone()
            .unwrap_or_else(|| class_name.to_string());
        let bucket = self
            .class_variables
            .entry((class_name.to_string(), name.to_string()))
            .or_default();
        if !bucket.contains(&ty) {
            bucket.push(ty.clone());
        }
        self.registry.add_class_variable_type(&class_name, name, ty);
    }

    fn current_local_class_variable_type(&self, class_name: &str, name: &str) -> Option<Type> {
        let mut current = Some(class_name.to_string());
        let mut seen = HashSet::new();
        while let Some(owner) = current {
            if !seen.insert(owner.clone()) {
                break;
            }
            if let Some(types) = self.class_variables.get(&(owner.clone(), name.to_string()))
                && !types.is_empty()
            {
                return Some(Type::from_type_vec_preserve_untyped(types.clone()));
            }
            current = self
                .registry
                .get_superclass(&owner)
                .map(std::borrow::ToOwned::to_owned);
        }
        None
    }

    pub(in crate::inference) fn current_class_variable_type(
        &self,
        class_name: &str,
        name: &str,
    ) -> Option<Type> {
        let class_name = self
            .cvar_owner_override
            .as_deref()
            .unwrap_or(class_name)
            .to_string();
        match (
            self.current_local_class_variable_type(&class_name, name),
            self.registry.lookup_class_variable_type(&class_name, name),
        ) {
            (Some(local), Some(registry)) => {
                Some(Type::from_type_vec_preserve_untyped(vec![local, registry]))
            }
            (Some(local), None) => Some(local),
            (None, Some(registry)) => Some(registry),
            (None, None) => None,
        }
    }

    pub(in crate::inference) fn record_global_variable(&mut self, name: &str, ty: Type) {
        let name = self.resolve_global_alias(name).to_string();
        self.registry.add_global_variable_type(&name, ty.clone());
        self.global_variables.insert(name, vec![ty]);
    }

    pub(in crate::inference) fn current_global_variable_type(&self, name: &str) -> Option<Type> {
        let name = self.resolve_global_alias(name);
        let name = self.resolve_global_alias(name);
        self.global_variables
            .get(name)
            .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
            .or_else(|| Self::builtin_global_variable_type(name))
            .or_else(|| self.registry.lookup_global_variable_type(name))
    }

    fn builtin_global_variable_type(name: &str) -> Option<Type> {
        match name {
            "$0" | "$PROGRAM_NAME" => Some(Type::String),
            "$!" => Some(Self::nilable(Type::Class(Sym::new("Exception")))),
            "$\"" | "$*" | "$LOADED_FEATURES" => Some(Type::Array(Some(Box::new(Type::String)))),
            "$$" | "$." => Some(Type::Integer),
            "$&" | "$'" | "$+" | "$," | "$/" | "$FILENAME" | "$\\" | "$_" | "$`" => {
                Some(Self::nilable(Type::String))
            }
            "$-W" => Some(Type::from_type_vec_preserve_untyped(vec![
                Type::LiteralInteger(0),
                Type::LiteralInteger(1),
                Type::LiteralInteger(2),
            ])),
            "$-a" | "$-l" | "$-p" => Some(Type::Bool),
            "$-d" | "$DEBUG" => Some(Type::Bool),
            "$-i" | "$-0" => Some(Self::nilable(Type::String)),
            "$-F" | "$;" => Some(Self::nilable(Type::from_type_vec_preserve_untyped(vec![
                Type::Class(Sym::new("Regexp")),
                Type::String,
            ]))),
            "$-I" | "$LOAD_PATH" | "$:" => Some(Type::Array(Some(Box::new(Type::String)))),
            "$-v" | "$-w" | "$VERBOSE" => Some(Self::nilable(Type::Bool)),
            "$<" => Some(Type::Class(Sym::new("RBS::Unnamed::ARGFClass"))),
            "$=" => Some(Type::False),
            "$>" | "$stdin" | "$stdout" | "$stderr" => Some(Type::Class(Sym::new("IO"))),
            "$?" => Some(Self::nilable(Type::Class(Sym::new("Process::Status")))),
            "$@" => Some(Self::nilable(Type::Array(Some(Box::new(Type::String))))),
            "$~" => Some(Self::nilable(Type::Class(Sym::new("MatchData")))),
            _ => None,
        }
    }

    pub(in crate::inference) fn nilable(ty: Type) -> Type {
        Type::from_type_vec_preserve_untyped(vec![ty, Type::Nil])
    }

    pub(in crate::inference) fn record_singleton_ivar(
        &mut self,
        class_name: &str,
        ivar_name: &str,
        ty: Type,
    ) {
        if crate::trace::enabled() {
            crate::trace::record_ivar_write(class_name, ivar_name, true, &ty);
        }
        let bucket = self
            .singleton_ivars
            .entry((class_name.to_string(), ivar_name.to_string()))
            .or_default();
        if !bucket.contains(&ty) {
            bucket.push(ty);
        }
        // A singleton method above this write already changed the ivar in place, so later
        // reads in this file see the array it may hold after that change.
        let appended = self
            .registry
            .pending_singleton_ivar_appends_for(class_name, ivar_name);
        if appended.is_empty() {
            return;
        }
        let mut current = Type::from_type_vec_preserve_untyped(bucket.clone());
        if !current.union_has_array_or_tuple() {
            return;
        }
        for appended in &appended {
            current = Type::array_after_changes_any_times(&current, appended);
        }
        *bucket = vec![current.clone()];
        if Self::should_export_class_body_singleton_ivar(&current) {
            self.registry
                .replace_singleton_ivar_type(class_name, ivar_name, current);
        }
    }

    pub(in crate::inference) fn record_class_body_singleton_ivar(
        &mut self,
        class_name: &str,
        ivar_name: &str,
        ty: Type,
    ) {
        if Self::should_export_class_body_singleton_ivar(&ty) {
            self.registry
                .add_singleton_ivar_type(class_name, ivar_name, ty.clone());
        }
        self.record_singleton_ivar(class_name, ivar_name, ty);
    }

    fn should_export_class_body_singleton_ivar(ty: &Type) -> bool {
        *ty != Type::Untyped
            && Self::is_concrete(ty)
            && Self::type_complexity(ty) <= Self::TUPLE_PUSH_COMPLEXITY_LIMIT
    }

    pub(in crate::inference) fn record_ivar_write(
        &mut self,
        class_name: &str,
        write_node: &ruby_prism::InstanceVariableWriteNode<'_>,
        value_type: Type,
        scope: &mut Scope,
    ) {
        let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        // Keep method-local writes separate from values inferred in other methods.
        scope.invalidate_self_facts_for_ivar_write(&ivar_name);
        if Self::can_track_ivar_write_locally(&write_node.value(), &value_type) {
            scope.set_self_fact(&ivar_name, value_type.clone());
        }
        let span = Self::fact_span(&write_node.location());
        self.record_ivar_type(class_name, &ivar_name, value_type, scope, span);
    }

    /// The source span that names a call or a write among a body's facts.
    pub(in crate::inference) fn fact_span(
        location: &ruby_prism::Location<'_>,
    ) -> Option<(usize, usize)> {
        Some((location.start_offset(), location.end_offset()))
    }

    pub(in crate::inference) fn record_ivar_type(
        &mut self,
        class_name: &str,
        ivar_name: &str,
        value_type: Type,
        scope: &Scope,
        span: Option<(usize, usize)>,
    ) {
        if scope.singleton_dispatch {
            self.record_singleton_ivar(class_name, ivar_name, value_type);
        } else {
            let value_type = Self::ivar_value_outside_initialize(scope, value_type);
            self.add_instance_ivar_write(class_name, ivar_name, value_type, span);
        }
    }

    pub(in crate::inference) fn add_instance_ivar_write(
        &mut self,
        class_name: &str,
        ivar_name: &str,
        value_type: Type,
        span: Option<(usize, usize)>,
    ) {
        self.note_body_fact(span, || BodyFactRecord::IvarWrite {
            class_name: Sym::new(class_name),
            ivar: Sym::new(ivar_name),
            value: value_type.clone(),
        });
        self.registry
            .add_ivar_type(class_name, ivar_name, value_type);
    }

    /// Stored ivar `ParamRef`s bind to `initialize` arguments, so another method's parameter is an
    /// unknown value. A call on an untyped receiver keeps that arm in the ivar's union.
    pub(in crate::inference) fn ivar_value_outside_initialize(scope: &Scope, value: Type) -> Type {
        if scope.method_name.as_deref() == Some("initialize") {
            return value;
        }
        match value {
            Type::Untyped | Type::ParamRef(_) | Type::KeywordParamRef(_) => {
                Type::ReceiverMethodRef(Box::new(Type::Untyped), Sym::new("itself"))
            }
            Type::Union(parts) => Type::Union(
                parts
                    .into_iter()
                    .map(|part| Self::ivar_value_outside_initialize(scope, part))
                    .collect(),
            ),
            other if TypeRegistry::type_contains_param_ref_static(&other) => {
                Self::substitute_param_refs_with_keywords(&other, &[], &HashMap::new())
            }
            other => other,
        }
    }

    pub(in crate::inference) fn can_track_ivar_write_locally(value: &Node<'_>, ty: &Type) -> bool {
        // Method return summaries may include branches excluded by this call's arguments, and
        // a literal result can depend on state the call reads (`@on = !@on`). A single object
        // type is still the value just written (`@setting = settings.find_or_initialize_by(..)`).
        let call_result_is_stable = match value {
            Node::CallNode { .. } => {
                matches!(ty, Type::Nil)
                    || value.as_call_node().is_some_and(|call| {
                        // `dup` keeps the receiver type. Other calls depend only on a literal.
                        call.receiver().is_some_and(|receiver| {
                            call.name().as_slice() == b"dup"
                                || Self::infer_context_free_node_type(&receiver).is_some()
                        }) && call
                            .arguments()
                            .is_none_or(|arguments| arguments.arguments().is_empty())
                            && call.block().is_none()
                            && !matches!(ty, Type::Union(_))
                    })
                    || (matches!(ty, Type::Class(_) | Type::Generic { .. })
                        && Self::is_concrete(ty))
            }
            _ => true,
        };
        call_result_is_stable && !Self::type_contains_receiver_resolution_ref(ty)
    }

    pub(in crate::inference) fn current_ivar_type(
        &self,
        class_name: &str,
        scope: &Scope,
        ivar_name: &str,
    ) -> Option<Type> {
        if let Some(ty) = scope.self_facts.get(ivar_name) {
            return Some(ty.clone());
        }
        if scope.singleton_dispatch {
            self.singleton_ivars
                .get(&(class_name.to_string(), ivar_name.to_string()))
                .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
                .or_else(|| {
                    self.registry
                        .lookup_singleton_ivar_type(class_name, ivar_name)
                })
        } else {
            self.registry
                .lookup_ivar_type(class_name, ivar_name)
                .or_else(|| {
                    self.registry
                        .lookup_ivar_type_through_ancestors(class_name, ivar_name)
                })
        }
    }
}
