//! `method(:name)` and `instance_method` objects.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    fn method_object_positional_param_count(method: &MethodDef) -> usize {
        method
            .param_infos
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .count()
    }

    fn rbs_method_type_positional_param_count(method_type: &rbs_ir::MethodType) -> usize {
        method_type.function_type.required_positionals.len()
            + method_type.function_type.optional_positionals.len()
            + usize::from(method_type.function_type.rest_positionals.is_some())
            + method_type.function_type.trailing_positionals.len()
    }

    pub(in crate::inference) fn direct_method_object_proc_target(
        &mut self,
        class_name: &str,
        proc_receiver: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(Type, String)> {
        if self
            .registry
            .method_call_has_user_source_definition("Method", "to_proc", false)
            || self.external_method_call_has_user_source_definition("Method", "to_proc", false)
        {
            return None;
        }
        let to_proc_call = proc_receiver.as_call_node()?;
        if to_proc_call.name().as_slice() != b"to_proc"
            || to_proc_call.arguments().is_some()
            || to_proc_call.block().is_some()
            || to_proc_call.is_safe_navigation()
        {
            return None;
        }
        let method_call = to_proc_call.receiver()?.as_call_node()?;
        if method_call.name().as_slice() != b"method"
            || method_call.block().is_some()
            || method_call.is_safe_navigation()
        {
            return None;
        }
        let receiver = method_call.receiver()?;
        let receiver_type = self.infer_node_type(class_name, &receiver, parse_result, scope);
        let receiver_class = self.type_to_class_name(&receiver_type)?;
        if self
            .registry
            .method_call_has_user_source_definition(&receiver_class, "method", false)
            || self.external_method_call_has_user_source_definition(
                &receiver_class,
                "method",
                false,
            )
        {
            return None;
        }
        let mut method_name_args = method_call.arguments()?.arguments().iter();
        let method_name_arg = method_name_args.next()?;
        if method_name_args.next().is_some() {
            return None;
        }
        let names =
            self.static_dispatch_names_from_arg(class_name, &method_name_arg, parse_result, scope)?;
        if names.len() != 1 {
            return None;
        }
        Some((receiver_type, names.into_iter().next()?))
    }

    pub(in crate::inference) fn resolve_method_object_proc(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        target_method: &str,
    ) -> Option<Type> {
        self.resolve_method_object_signature(class_name, receiver_type, target_method)
            .map(|ty| ty.with_callable_kind(CallableKind::Method))
    }

    fn resolve_method_object_signature(
        &mut self,
        _class_name: &str,
        receiver_type: &Type,
        target_method: &str,
    ) -> Option<Type> {
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        let method_is_singleton = matches!(receiver_type, Type::Singleton(_));

        if let Some((return_type, param_count)) = self
            .registry
            .lookup_method_def(&receiver_class, target_method, method_is_singleton)
            .and_then(|method| {
                let return_type = method.raw_return_type.clone();
                (method.rbs_method_types.is_empty() || return_type != Type::Untyped).then(|| {
                    (
                        return_type,
                        Self::method_object_positional_param_count(method),
                    )
                })
            })
        {
            let return_type = self.resolve_self_type(&return_type, receiver_type);
            return Some(Type::proc_untyped_params(
                return_type,
                param_count,
                false,
                None,
            ));
        }

        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut base_type_vars,
        );

        let overloads = self.collect_owned_rbs_overloads(
            &receiver_class,
            target_method,
            method_is_singleton,
            true,
        );
        if let Some(overload) = overloads
            .iter()
            .find(|mt| mt.method_type.block.is_none())
            .or_else(|| overloads.first())
        {
            let method_type = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in base_type_vars {
                type_vars.entry(name).or_insert(ty);
            }
            let return_type = Self::substitute_rbs_return_type_vars(
                &method_type.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            if Self::is_concrete(&return_type) && return_type != Type::Untyped {
                return Some(Type::proc_untyped_params(
                    return_type,
                    Self::rbs_method_type_positional_param_count(method_type),
                    false,
                    None,
                ));
            }
        }

        Some(Type::proc_untyped_params(
            Type::ReceiverMethodRef(Box::new(receiver_type.clone()), Sym::new(target_method)),
            1,
            false,
            None,
        ))
    }

    fn unbound_method_return_type(ty: &Type) -> Type {
        match ty {
            Type::SelfType => Type::ParamRef(0),
            Type::ParamRef(idx) => Type::ParamRef(idx.saturating_add(1)),
            Type::Union(parts) => {
                let shifted: Vec<Type> =
                    parts.iter().map(Self::unbound_method_return_type).collect();
                Type::from_type_vec_preserve_untyped(shifted)
            }
            Type::Intersection(parts) => {
                Type::Intersection(parts.iter().map(Self::unbound_method_return_type).collect())
            }
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(Self::unbound_method_return_type(inner))))
            }
            Type::Hash(key, value) => Type::Hash(
                key.as_ref()
                    .map(|key| Box::new(Self::unbound_method_return_type(key))),
                value
                    .as_ref()
                    .map(|value| Box::new(Self::unbound_method_return_type(value))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: Self::unbound_method_return_type(&field.value),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => {
                Type::Tuple(elems.iter().map(Self::unbound_method_return_type).collect())
            }
            Type::ReceiverMethodRef(receiver_type, method_name) => Type::ReceiverMethodRef(
                Box::new(Self::unbound_method_return_type(receiver_type)),
                *method_name,
            ),
            Type::PatternIndexRef(subject, index) => {
                Type::PatternIndexRef(Box::new(Self::unbound_method_return_type(subject)), *index)
            }
            Type::PatternRestRef(subject) => {
                Type::PatternRestRef(Box::new(Self::unbound_method_return_type(subject)))
            }
            Type::SplatRef(parts) => {
                Type::SplatRef(Box::new(Self::unbound_method_return_type(parts)))
            }
            Type::PatternKeyRef(subject, key) => Type::PatternKeyRef(
                Box::new(Self::unbound_method_return_type(subject)),
                key.clone(),
            ),
            Type::PatternKeyRestRef(subject, keys) => Type::PatternKeyRestRef(
                Box::new(Self::unbound_method_return_type(subject)),
                keys.clone(),
            ),
            Type::Proc(proc_type) => {
                Type::Proc(Box::new(proc_type.map_types(|return_type| {
                    Self::unbound_method_return_type(return_type)
                })))
            }
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn bind_first_positional_param_ref(
        ty: &Type,
        bound_receiver: &Type,
    ) -> Type {
        match ty {
            Type::ParamRef(0) => bound_receiver.clone(),
            Type::ParamRef(idx) => idx
                .checked_sub(1)
                .map(Type::ParamRef)
                .unwrap_or(Type::Untyped),
            Type::Union(parts) => {
                let shifted: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::bind_first_positional_param_ref(part, bound_receiver))
                    .collect();
                Type::from_type_vec_preserve_untyped(shifted)
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| Self::bind_first_positional_param_ref(part, bound_receiver))
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::bind_first_positional_param_ref(inner, bound_receiver),
            ))),
            Type::Hash(key, value) => Type::Hash(
                key.as_ref().map(|key| {
                    Box::new(Self::bind_first_positional_param_ref(key, bound_receiver))
                }),
                value.as_ref().map(|value| {
                    Box::new(Self::bind_first_positional_param_ref(value, bound_receiver))
                }),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: Self::bind_first_positional_param_ref(&field.value, bound_receiver),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|elem| Self::bind_first_positional_param_ref(elem, bound_receiver))
                    .collect(),
            ),
            Type::ReceiverMethodRef(receiver_type, method_name) => Type::ReceiverMethodRef(
                Box::new(Self::bind_first_positional_param_ref(
                    receiver_type,
                    bound_receiver,
                )),
                *method_name,
            ),
            Type::PatternIndexRef(subject, index) => Type::PatternIndexRef(
                Box::new(Self::bind_first_positional_param_ref(
                    subject,
                    bound_receiver,
                )),
                *index,
            ),
            Type::PatternRestRef(subject) => Type::PatternRestRef(Box::new(
                Self::bind_first_positional_param_ref(subject, bound_receiver),
            )),
            Type::SplatRef(parts) => Type::SplatRef(Box::new(
                Self::bind_first_positional_param_ref(parts, bound_receiver),
            )),
            Type::PatternKeyRef(subject, key) => Type::PatternKeyRef(
                Box::new(Self::bind_first_positional_param_ref(
                    subject,
                    bound_receiver,
                )),
                key.clone(),
            ),
            Type::PatternKeyRestRef(subject, keys) => Type::PatternKeyRestRef(
                Box::new(Self::bind_first_positional_param_ref(
                    subject,
                    bound_receiver,
                )),
                keys.clone(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                Self::bind_first_positional_param_ref(return_type, bound_receiver)
            }))),
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn resolve_unbound_method_object_proc_for_owner(
        &mut self,
        owner_class: &str,
        target_method: &str,
    ) -> Option<Type> {
        self.resolve_unbound_method_object_signature(owner_class, target_method)
            .map(|ty| ty.with_callable_kind(CallableKind::UnboundMethod))
    }

    fn resolve_unbound_method_object_signature(
        &mut self,
        owner_class: &str,
        target_method: &str,
    ) -> Option<Type> {
        self.ensure_class_available(owner_class);
        let instance_receiver = Type::Class(Sym::new(owner_class));

        if let Some((return_type, param_count)) = self
            .lookup_instance_method_def_for_unbound_owner(owner_class, target_method)
            .and_then(|method| {
                let return_type = method.raw_return_type.clone();
                (method.rbs_method_types.is_empty() || return_type != Type::Untyped).then(|| {
                    let param_count = Self::method_object_positional_param_count(&method);
                    (return_type, param_count)
                })
            })
        {
            return Some(Type::proc_untyped_params(
                Self::unbound_method_return_type(&return_type),
                param_count.saturating_add(1),
                false,
                None,
            ));
        }

        let receiver_type_args = Self::extract_type_args(&instance_receiver);
        let mut base_type_vars = self.class_type_vars_from_args(owner_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(owner_class, &receiver_type_args, &mut base_type_vars);

        let overloads = self.collect_owned_rbs_overloads(owner_class, target_method, false, true);
        if let Some(overload) = overloads
            .iter()
            .find(|mt| mt.method_type.block.is_none())
            .or_else(|| overloads.first())
        {
            let method_type = &overload.method_type;
            let mut type_vars = self.class_type_vars_for_method_owner(
                owner_class,
                &instance_receiver,
                &overload.owner_class,
            );
            for (name, ty) in base_type_vars {
                type_vars.entry(name).or_insert(ty);
            }
            let return_type = Self::substitute_rbs_return_type_vars(
                &method_type.function_type.return_type,
                &type_vars,
                &instance_receiver,
            );
            let return_type = Self::unbound_method_return_type(&return_type);
            if return_type != Type::Untyped {
                return Some(Type::proc_untyped_params(
                    return_type,
                    Self::rbs_method_type_positional_param_count(method_type).saturating_add(1),
                    false,
                    None,
                ));
            }
        }

        Some(Type::proc_untyped_params(
            Type::ReceiverMethodRef(Box::new(instance_receiver), Sym::new(target_method)),
            1,
            false,
            None,
        ))
    }

    pub(in crate::inference) fn lookup_instance_method_def_for_unbound_owner(
        &self,
        owner_class: &str,
        target_method: &str,
    ) -> Option<MethodDef> {
        if let Some(method) = self
            .registry
            .lookup_method_def(owner_class, target_method, false)
        {
            return Some(method.clone());
        }
        self.registry
            .resolve_method_call_owners(owner_class, target_method, false)
            .into_iter()
            .find_map(|(owner, is_singleton)| {
                if is_singleton {
                    return None;
                }
                self.registry
                    .lookup_method_def(&owner, target_method, false)
                    .cloned()
            })
    }

    fn unbound_method_owner_from_receiver_type(
        &self,
        current_class_name: &str,
        receiver_type: &Type,
    ) -> Option<String> {
        match receiver_type {
            Type::Singleton(name) => Some((name.clone()).to_string()),
            Type::Class(name) if self.registry.class_data_for(name).is_some() => {
                Some((name.clone()).to_string())
            }
            Type::Class(name) if matches!(name.as_str(), "Class" | "Module") => {
                Some(current_class_name.to_string())
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn unbound_method_owner_from_receiver(
        &self,
        current_class_name: &str,
        receiver: &Node<'_>,
        receiver_type: &Type,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        if matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            let path = self.resolve_constant_path(receiver, parse_result);
            let bare = path.strip_prefix("::").unwrap_or(&path);
            if self.registry.class_data_for(bare).is_some() {
                return Some(bare.to_string());
            }
        }

        self.unbound_method_owner_from_receiver_type(current_class_name, receiver_type)
    }

    pub(in crate::inference) fn proc_block_argument_return_type(
        &mut self,
        return_type: &Type,
        param_count: usize,
        receiver_type: &Type,
        method_name: &str,
    ) -> Type {
        if param_count == 0 {
            return self.resolve_receiver_method_refs(return_type);
        }

        let elem_type = Self::symbol_proc_subject_type(receiver_type, method_name);
        let arg_types = if param_count == 1 {
            vec![elem_type]
        } else {
            Self::destructure_single_block_param_type(&elem_type, param_count)
                .unwrap_or_else(|| vec![elem_type; param_count])
        };
        let substituted = Self::substitute_param_refs(return_type, &arg_types);
        self.resolve_receiver_method_refs(&substituted)
    }
}
