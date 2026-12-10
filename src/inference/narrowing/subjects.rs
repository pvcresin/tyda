//! What a narrowing applies to, and truthiness filters.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn extract_local_var_name(node: &Node<'_>) -> Option<String> {
        if let Node::LocalVariableReadNode { .. } = node {
            let read = node.as_local_variable_read_node()?;
            Some(String::from_utf8_lossy(read.name().as_slice()).to_string())
        } else {
            None
        }
    }

    pub(in crate::inference) fn extract_local_var_name_in_scope(
        node: &Node<'_>,
        scope: &Scope,
    ) -> Option<String> {
        if let Some(name) = Self::extract_local_var_name(node) {
            return Some(name);
        }
        let call = node.as_call_node()?;
        if call.receiver().is_some() || call.arguments().is_some() || call.block().is_some() {
            return None;
        }
        let name = String::from_utf8_lossy(call.name().as_slice()).to_string();
        scope.get(&name).is_some().then_some(name)
    }

    pub(in crate::inference) fn extract_narrow_subject_in_scope(
        node: &Node<'_>,
        scope: &Scope,
    ) -> Option<NarrowSubject> {
        if let Some(name) = Self::extract_local_var_name_in_scope(node, scope) {
            return Some(NarrowSubject::Local(name));
        }
        if let Some(read) = node.as_instance_variable_read_node() {
            return Some(NarrowSubject::Ivar(
                String::from_utf8_lossy(read.name().as_slice()).to_string(),
            ));
        }
        let call = node.as_call_node()?;
        if !is_self_reader_call(&call) {
            return None;
        }
        Some(NarrowSubject::SelfMethod(
            String::from_utf8_lossy(call.name().as_slice()).to_string(),
        ))
    }

    pub(in crate::inference) fn resolve_subject_input_type(
        &self,
        class_name: &str,
        scope: &Scope,
        subject: &NarrowSubject,
    ) -> Option<Type> {
        match subject {
            NarrowSubject::Local(name) => {
                Some(self.resolve_narrowing_input_type(class_name, scope, scope.get(name)?))
            }
            // An ivar that later methods write reads as a deferred reference, which a guard
            // narrows like any value.
            NarrowSubject::Ivar(name) => scope
                .self_facts
                .get(name)
                .cloned()
                .or_else(|| self.current_ivar_type(class_name, scope, name))
                .or_else(|| (!scope.singleton_dispatch).then(|| Type::IvarRef(Sym::new(name)))),
            NarrowSubject::SelfMethod(name) => scope.self_facts.get(name).cloned().or_else(|| {
                if scope.singleton_dispatch {
                    return None;
                }
                let deferred = Type::MethodReturnRef(Sym::new(class_name), Sym::new(name));
                let is_reader = self.is_pure_ivar_reader(class_name, false, name);
                if is_reader && !self.reader_writers_are_collected(class_name, name) {
                    return Some(deferred);
                }
                if is_reader
                    && let Some(ty) = self
                        .registry
                        .resolve_attr_reader_return_type(class_name, name, false)
                    && !Self::contains_unresolved_ref(&ty)
                    && ty != Type::Untyped
                {
                    return Some(if self.reader_has_other_writers(class_name, name) {
                        deferred
                    } else {
                        ty
                    });
                }
                let Some(sig) = self.registry.lookup_method_sig(class_name, name) else {
                    return Some(deferred);
                };
                // An untyped return stays deferred, so a read narrows what its call infers.
                Some(
                    if Self::contains_unresolved_ref(&sig.return_type)
                        || sig.return_type == Type::Untyped
                    {
                        deferred
                    } else {
                        sig.return_type
                    },
                )
            }),
            NarrowSubject::SourceRead(key) => scope.self_facts.get(key).cloned(),
            NarrowSubject::HashKey(..) => None,
        }
    }

    /// A class body in another file (CLI) leaves its ivar writers to that file, so the reader's
    /// type here has only part of them, as a plain call of it does.
    fn reader_writers_are_collected(&self, class_name: &str, reader: &str) -> bool {
        self.registry
            .first_method_call_owner_cached(class_name, reader, false)
            .is_some_and(|(owner, _)| self.class_instance_ivar_writes.contains_key(&*owner))
    }

    /// A reader's current type only covers the writers seen so far, so it cannot rule out a branch.
    fn reader_has_other_writers(&self, class_name: &str, reader: &str) -> bool {
        if self
            .registry
            .lookup_method_def(class_name, &format!("{reader}="), false)
            .is_some()
        {
            return true;
        }
        let ivar = format!("@{reader}");
        self.class_instance_ivar_writes
            .get(class_name)
            .is_some_and(|writes_by_method| {
                writes_by_method
                    .iter()
                    .any(|(method, names)| method != "initialize" && names.contains(ivar.as_str()))
            })
    }

    /// An ivar whose writers are not collected yet stays a deferred reference, like a local alias of it.
    pub(in crate::inference) fn uncollected_ivar_type(
        subject: &NarrowSubject,
        scope: &Scope,
    ) -> Option<Type> {
        match subject {
            NarrowSubject::Ivar(name) if !scope.singleton_dispatch => {
                Some(Type::IvarRef(Sym::new(name)))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_symbol_literal_name(node: &Node<'_>) -> Option<String> {
        match node {
            Node::SymbolNode { .. } => {
                let sym = node.as_symbol_node()?;
                Some(String::from_utf8_lossy(sym.unescaped()).to_string())
            }
            Node::StringNode { .. } => {
                let string = node.as_string_node()?;
                Some(String::from_utf8_lossy(string.unescaped()).to_string())
            }
            _ => {
                let raw = String::from_utf8_lossy(node.location().as_slice()).to_string();
                raw.strip_prefix(':')
                    .map(|sym| sym.to_string())
                    .or_else(|| {
                        raw.strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .map(|s| s.to_string())
                    })
                    .or_else(|| {
                        raw.strip_prefix('\'')
                            .and_then(|s| s.strip_suffix('\''))
                            .map(|s| s.to_string())
                    })
            }
        }
    }

    pub(in crate::inference) fn resolve_narrowing_input_type(
        &self,
        class_name: &str,
        scope: &Scope,
        ty: &Type,
    ) -> Type {
        if matches!(ty, Type::ParamRef(_) | Type::KeywordParamRef(_))
            && let Some(method_name) = scope.method_name.as_deref()
            && let Some(is_singleton) = scope.method_context_singleton_dispatch
            && self
                .registry
                .is_generated_column_accessor(class_name, method_name, is_singleton)
        {
            // The method being defined replaces the generated accessor; its parameters are its own.
            return ty.clone();
        }
        match ty {
            Type::ParamRef(idx) => {
                let Some(method_name) = scope.method_name.as_deref() else {
                    return ty.clone();
                };
                let Some(is_singleton) = scope.method_context_singleton_dispatch else {
                    return ty.clone();
                };
                let Some(param) = self
                    .registry
                    .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
                    .and_then(|sig| sig.params.get(*idx).cloned())
                else {
                    return ty.clone();
                };
                let default_only = self
                    .registry
                    .lookup_method_def_for_dispatch(class_name, method_name, is_singleton)
                    .and_then(|method| method.param_infos.get(*idx))
                    .is_some_and(|info| {
                        info.kind == ParamKind::Optional
                            && info.default_type.as_ref().is_some_and(|default_type| {
                                default_type.clone().widen_arg_for_param() == param.param_type
                            })
                    });
                if default_only {
                    ty.clone()
                } else {
                    param.param_type
                }
            }
            Type::KeywordParamRef(name) => {
                let Some(method_name) = scope.method_name.as_deref() else {
                    return ty.clone();
                };
                let Some(is_singleton) = scope.method_context_singleton_dispatch else {
                    return ty.clone();
                };
                let Some(param) = self
                    .registry
                    .lookup_method_sig_for_dispatch(class_name, method_name, is_singleton)
                    .and_then(|sig| sig.params.into_iter().find(|param| param.name == *name))
                else {
                    return ty.clone();
                };
                let default_only = self
                    .registry
                    .lookup_method_def_for_dispatch(class_name, method_name, is_singleton)
                    .and_then(|method| method.param_infos.iter().find(|info| info.name == *name))
                    .is_some_and(|info| {
                        info.kind == ParamKind::KeywordOptional
                            && info.default_type.as_ref().is_some_and(|default_type| {
                                default_type.clone().widen_arg_for_param() == param.param_type
                            })
                    });
                if default_only {
                    ty.clone()
                } else {
                    param.param_type
                }
            }
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn negate_narrowing(
        &self,
        class_name: &str,
        scope: &Scope,
        subject: &NarrowSubject,
        narrow_ty: &Type,
    ) -> Option<Type> {
        // Resolve the subject's current type just once (for a local, the existing
        // resolve_narrowing_input_type; for an ivar, the fact/declared type).
        let current = self.resolve_subject_input_type(class_name, scope, subject)?;
        if *narrow_ty == Type::Nil {
            Some(Self::remove_nil(&current))
        } else if *narrow_ty == Type::Top {
            Self::falsy_only(&current)
        } else {
            if current == Type::Bool {
                match narrow_ty {
                    Type::True => return Some(Type::False),
                    Type::False => return Some(Type::True),
                    _ => {}
                }
            }
            if let Some(remaining) = Self::subtract_narrowed_union_parts(&current, narrow_ty) {
                return Some(remaining);
            }
            if let Some(even_branch) = Self::filter_integer_parity(&current, true)
                && *narrow_ty == even_branch
            {
                return Self::filter_integer_parity(&current, false);
            }
            if let Some(odd_branch) = Self::filter_integer_parity(&current, false)
                && *narrow_ty == odd_branch
            {
                return Self::filter_integer_parity(&current, true);
            }
            None
        }
    }

    pub(in crate::inference) fn filter_integer_parity(ty: &Type, want_even: bool) -> Option<Type> {
        match ty {
            Type::LiteralInteger(value) => {
                ((*value % 2 == 0) == want_even).then_some(Type::LiteralInteger(*value))
            }
            Type::Integer => Some(Type::Integer),
            Type::Union(parts) => {
                let filtered: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| Self::filter_integer_parity(part, want_even))
                    .collect();
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn blank_only(ty: &Type) -> Option<Type> {
        let mut out: Vec<Type> = Vec::new();
        Self::collect_blank_projection(ty, &mut out);
        match out.len() {
            0 => None,
            1 => out.into_iter().next(),
            _ => Some(Type::from_type_vec_preserve_untyped(out)),
        }
    }

    fn collect_blank_projection(ty: &Type, out: &mut Vec<Type>) {
        match ty {
            Type::Nil => out.push(Type::Nil),
            Type::False => out.push(Type::False),
            Type::Bool => out.push(Type::False),
            Type::True => {}
            Type::String => out.push(Type::String),
            Type::LiteralString(value) => {
                if value.is_empty() {
                    out.push(ty.clone());
                }
            }
            Type::Array(_) | Type::Hash(_, _) => out.push(ty.clone()),
            Type::Tuple(elems) => {
                if elems.is_empty() {
                    out.push(ty.clone());
                }
            }
            Type::Record(fields) => {
                if fields.is_empty() {
                    out.push(ty.clone());
                }
            }
            Type::Untyped
            | Type::Todo
            | Type::Top
            | Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockYieldRef(..)
            | Type::BlockCallRef(..)
            | Type::BlockReturnRef
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _) => out.push(ty.clone()),
            Type::Union(parts) => {
                for part in parts {
                    Self::collect_blank_projection(part, out);
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn falsy_only(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil => Some(Type::Nil),
            Type::False => Some(Type::False),
            Type::Bool => Some(Type::False),
            Type::Untyped | Type::Todo | Type::Top => Some(ty.clone()),
            Type::Union(parts) => {
                let filtered: Vec<Type> = parts.iter().filter_map(Self::falsy_only).collect();
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_) => Type::project_falsy(ty),
            _ => None,
        }
    }

    pub(in crate::inference) fn truthy_only(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil | Type::False | Type::Void | Type::Bot => None,
            Type::Bool => Some(Type::True),
            Type::Untyped | Type::Todo | Type::Top => Some(ty.clone()),
            Type::Union(parts) => {
                let filtered: Vec<Type> = parts.iter().filter_map(Self::truthy_only).collect();
                match filtered.len() {
                    0 => None,
                    1 => filtered.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(filtered)),
                }
            }
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_) => Type::project_truthy(ty),
            _ => Some(ty.clone()),
        }
    }

    pub(in crate::inference) fn deferred_falsy_only(ty: &Type) -> Option<Type> {
        Type::project_falsy(ty)
    }

    pub(in crate::inference) fn deferred_truthy_only(ty: &Type) -> Option<Type> {
        Type::project_truthy(ty)
    }

    pub(in crate::inference) fn contains_nil(ty: &Type) -> bool {
        match ty {
            Type::Nil => true,
            Type::Union(parts) => parts.contains(&Type::Nil),
            _ => false,
        }
    }

    pub(in crate::inference) fn rails_presence_return_type(receiver_type: &Type) -> Type {
        match receiver_type {
            Type::Nil | Type::False => Type::Nil,
            Type::True
            | Type::Integer
            | Type::LiteralInteger(_)
            | Type::Float
            | Type::LiteralFloat(_)
            | Type::Symbol
            | Type::LiteralSymbol(_) => receiver_type.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(Self::rails_presence_return_type)
                    .collect::<Vec<_>>(),
            ),
            Type::Untyped => Type::from_type_vec_preserve_untyped(vec![Type::Untyped, Type::Nil]),
            Type::String
            | Type::LiteralString(_)
            | Type::Array(_)
            | Type::Tuple(_)
            | Type::Hash(_, _)
            | Type::Record(_) => {
                Type::from_type_vec_preserve_untyped(vec![receiver_type.clone(), Type::Nil])
            }
            _ => Type::from_type_vec_preserve_untyped(vec![receiver_type.clone(), Type::Nil]),
        }
    }

    pub(crate) fn remove_nil(ty: &Type) -> Type {
        Type::project_non_nil(ty)
    }

    /// A subject proven non-nil; a deferred part keeps that proof as a projection. `None`
    /// when nothing is left. A parameter reference stays as it is: its call-site types do not
    /// reach a projection of it through an ivar write yet.
    pub(in crate::inference) fn non_nil_subject_type(ty: &Type) -> Option<Type> {
        let non_nil_part = |part: &Type| match part {
            Type::ParamRef(_) | Type::KeywordParamRef(_) => part.clone(),
            _ => Self::remove_nil(part),
        };
        let projected = match ty {
            Type::Union(parts) => {
                let parts: Vec<Type> = parts
                    .iter()
                    .filter(|part| **part != Type::Nil)
                    .map(non_nil_part)
                    .filter(|part| *part != Type::Bot)
                    .collect();
                match parts.len() {
                    0 => return None,
                    1 => parts.into_iter().next()?,
                    _ => Type::from_type_vec_preserve_untyped(parts),
                }
            }
            _ => non_nil_part(ty),
        };
        Some(projected).filter(|ty| *ty != Type::Bot)
    }
}
