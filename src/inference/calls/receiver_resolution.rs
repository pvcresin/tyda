//! Resolving receivers that are not known yet.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn flatten_element_types(ty: &Type) -> Vec<Type> {
        match ty {
            Type::Tuple(elems) => elems.iter().flat_map(Self::flatten_element_types).collect(),
            Type::Array(Some(inner)) => Self::flatten_element_types(inner),
            Type::Array(None) => vec![Type::Untyped],
            other => vec![other.clone()],
        }
    }

    pub(in crate::inference) fn try_resolve_receiver_inline(
        &self,
        class_name: &str,
        receiver: &Type,
    ) -> Type {
        self.try_resolve_receiver_inline_depth(class_name, receiver, 0)
    }

    fn try_resolve_receiver_inline_depth(
        &self,
        class_name: &str,
        receiver: &Type,
        depth: usize,
    ) -> Type {
        if depth >= 8 {
            return receiver.clone();
        }
        match receiver {
            Type::IvarRef(ivar_name) => {
                let ivar_type = self.registry.lookup_ivar_type(class_name, ivar_name);
                match ivar_type {
                    Some(Type::Untyped) | None => self
                        .registry
                        .infer_attr_type_from_initialize(class_name, ivar_name)
                        .unwrap_or_else(|| receiver.clone()),
                    Some(ref ty) if Self::is_concrete(ty) => ty.clone(),
                    Some(ref ty) if Self::ivar_value_names_writer_param(ty) => receiver.clone(),
                    Some(ty) => self.try_resolve_receiver_inline_depth(class_name, &ty, depth + 1),
                }
            }
            Type::BlockCallRef(call, _) if !self.registry.call_reads_own_block(call) => {
                self.try_resolve_receiver_inline_depth(class_name, call, depth + 1)
            }
            Type::MethodReturnRef(ref_class, method_name) => {
                if let Some(ty) =
                    self.registry
                        .lookup_method_return_type_with_hint(ref_class, method_name, false)
                {
                    if Self::is_concrete(&ty) {
                        return ty;
                    }
                    return self.try_resolve_receiver_inline_depth(class_name, &ty, depth + 1);
                }
                receiver.clone()
            }
            Type::ReceiverMethodRef(inner_receiver, method_name) => {
                let resolved_inner =
                    self.try_resolve_receiver_inline_depth(class_name, inner_receiver, depth + 1);
                if Self::is_concrete(&resolved_inner) && &resolved_inner != inner_receiver.as_ref()
                {
                    Type::ReceiverMethodRef(Box::new(resolved_inner), *method_name)
                } else {
                    receiver.clone()
                }
            }
            _ => receiver.clone(),
        }
    }

    pub(in crate::inference) fn is_unresolved_receiver(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Untyped
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::ReceiverMethodRef(_, _)
                | Type::MethodReturnRef(_, _)
                | Type::BlockCallRef(..)
                | Type::PatternIndexRef(_, _)
                | Type::PatternKeyRef(_, _)
                | Type::PatternRestRef(_)
                | Type::PatternTrailingRef(_, _)
                | Type::BlockYieldRef(_, _)
                | Type::PatternKeyRestRef(_, _)
                | Type::SplatRef(_)
                | Type::TruthyProjection(_)
                | Type::FalsyProjection(_)
                | Type::NonNilProjection(_)
                | Type::OrWriteReader(_)
        )
    }

    /// A call on a union dispatches per arm. A typed arm resolves as usual, an `untyped` arm yields
    /// `untyped`, and an arm known only later keeps a deferred call when nothing else depends on
    /// the call's arguments or block. A `nil` arm has no method to dispatch to.
    pub(in crate::inference) fn dispatch_receiver_union_with_unknown_arm(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        receiver: &Node<'_>,
        receiver_type: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let Type::Union(parts) = receiver_type else {
            return None;
        };
        let call = node.as_call_node()?;
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        if !parts.iter().any(Self::is_unresolved_receiver)
            || matches!(method_name.as_ref(), "presence" | "presence_in")
        {
            return None;
        }
        let location = receiver.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        if self
            .receiver_type_override
            .as_ref()
            .is_some_and(|(active_start, active_end, _)| {
                *active_start == start && *active_end == end
            })
        {
            return None;
        }
        let typed_arms: Vec<Type> = parts
            .iter()
            .filter(|part| !Self::is_unresolved_receiver(part) && **part != Type::Nil)
            .cloned()
            .collect();
        // Without typed arms, a `nil` arm decides nothing when `NilClass` lacks the method. Safe
        // navigation and Rails `try` keep their own `nil` result.
        if typed_arms.is_empty()
            && (call.is_safe_navigation()
                || (self.rails_feature_enabled() && matches!(method_name.as_ref(), "try" | "try!"))
                || !parts.contains(&Type::Nil)
                || self.type_responds_to_method(&Type::Nil, &method_name) != Some(false))
        {
            return None;
        }
        let saved_override =
            self.receiver_type_override
                .replace((start, end, receiver_type.clone()));
        // Hover, diagnostics, and call sites keep seeing the whole union. A walk that is already
        // dispatching an arm has its enclosing whole-union walk for that.
        if !self.dispatching_typed_receiver_arm {
            self.infer_node_type_inner(class_name, node, parse_result, scope);
        }
        let mut results = Vec::new();
        if !typed_arms.is_empty() {
            self.receiver_type_override = Some((start, end, Type::from_type_vec(typed_arms)));
            let saved_snapshots = std::mem::replace(&mut self.record_hover_snapshots, false);
            let saved_dispatching =
                std::mem::replace(&mut self.dispatching_typed_receiver_arm, true);
            // The whole-union walk above already took the view without declared block types.
            let saved_chain = std::mem::replace(&mut self.block_pass_chain, BlockPassChain::Bound);
            results.push(self.infer_node_type_inner(class_name, node, parse_result, scope));
            self.block_pass_chain = saved_chain;
            self.dispatching_typed_receiver_arm = saved_dispatching;
            self.record_hover_snapshots = saved_snapshots;
        }
        self.receiver_type_override = saved_override;

        let can_defer = call.block().is_none()
            && call
                .arguments()
                .is_none_or(|arguments| arguments.arguments().iter().next().is_none());
        let known_predicate = self.is_known_rails_boolean_predicate(&method_name);
        for part in parts
            .iter()
            .filter(|part| Self::is_unresolved_receiver(part))
        {
            results.push(if known_predicate {
                Type::Bool
            } else if *part == Type::Untyped || !can_defer {
                Type::Untyped
            } else {
                Type::ReceiverMethodRef(Box::new(part.clone()), Sym::new(&method_name))
            });
        }
        Some(Type::from_type_vec_preserve_untyped(results))
    }

    /// Rails `blank?` / `present?` return `bool` on any receiver, unknown ones included, unless
    /// source redefines them.
    pub(in crate::inference) fn is_known_rails_boolean_predicate(&self, method_name: &str) -> bool {
        self.rails_feature_enabled()
            && matches!(method_name, "blank?" | "present?")
            && !self.source_method_name_is_defined(method_name)
    }

    pub(in crate::inference) fn note_param_call_shape_drop(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        result: &Type,
    ) {
        if self.replaying_method_body {
            return;
        }
        let Some(body) = self.active_method_body.as_mut() else {
            return;
        };
        let has_shape = call_node.block().is_some()
            || call_node
                .arguments()
                .is_some_and(|arguments| arguments.arguments().iter().next().is_some());
        if !has_shape || (Self::is_concrete(result) && !Self::type_contains_untyped(result)) {
            return;
        }
        fn collect_params(ty: &Type, positional: &mut Vec<usize>, keywords: &mut Vec<Sym>) {
            match ty {
                Type::ParamRef(index) if !positional.contains(index) => positional.push(*index),
                Type::KeywordParamRef(name) if !keywords.contains(name) => keywords.push(*name),
                Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                    for part in parts {
                        collect_params(part, positional, keywords);
                    }
                }
                Type::Array(Some(inner))
                | Type::SplatRef(inner)
                | Type::PatternRestRef(inner)
                | Type::PatternIndexRef(inner, _)
                | Type::PatternTrailingRef(inner, _)
                | Type::BlockYieldRef(inner, _)
                | Type::PatternKeyRef(inner, _)
                | Type::PatternKeyRestRef(inner, _)
                | Type::ReceiverMethodRef(inner, _)
                | Type::TruthyProjection(inner)
                | Type::FalsyProjection(inner)
                | Type::NonNilProjection(inner)
                | Type::OrWriteReader(inner) => collect_params(inner, positional, keywords),
                Type::DeferredSafeNavigation(receiver, result)
                | Type::BlockCallRef(receiver, result) => {
                    collect_params(receiver, positional, keywords);
                    collect_params(result, positional, keywords);
                }
                _ => {}
            }
        }
        collect_params(
            receiver_type,
            &mut body.shape_lost_params,
            &mut body.shape_lost_keywords,
        );
    }

    /// Whether an argument has a type without inferring it again: a literal, a constant, a
    /// typed local, or a keyword or hash holding one.
    fn argument_type_is_known(argument: &Node<'_>, scope: &Scope) -> bool {
        let known = |ty: &Type| {
            Self::is_concrete(ty)
                && !Self::type_contains_untyped(ty)
                && !TypeRegistry::type_contains_param_ref_static(ty)
        };
        match argument {
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => true,
            Node::LocalVariableReadNode { .. } => Self::extract_local_var_name(argument)
                .and_then(|name| scope.get(&name))
                .is_some_and(known),
            Node::KeywordHashNode { .. } | Node::HashNode { .. } => {
                let elements: Vec<Node<'_>> = match argument {
                    Node::KeywordHashNode { .. } => argument
                        .as_keyword_hash_node()
                        .map(|hash| hash.elements().iter().collect())
                        .unwrap_or_default(),
                    _ => argument
                        .as_hash_node()
                        .map(|hash| hash.elements().iter().collect())
                        .unwrap_or_default(),
                };
                elements.iter().any(|element| {
                    element
                        .as_assoc_node()
                        .is_some_and(|assoc| Self::argument_type_is_known(&assoc.value(), scope))
                })
            }
            _ => Self::infer_context_free_node_type(argument).is_some_and(|ty| known(&ty)),
        }
    }

    fn argument_is_plain_read(argument: &Node<'_>) -> bool {
        match argument {
            Node::LocalVariableReadNode { .. } => true,
            Node::CallNode { .. } => argument.as_call_node().is_some_and(|call| {
                call.receiver().is_none() && call.arguments().is_none() && call.block().is_none()
            }),
            Node::KeywordHashNode { .. } => argument.as_keyword_hash_node().is_some_and(|hash| {
                hash.elements().iter().all(|element| {
                    element
                        .as_assoc_node()
                        .is_some_and(|assoc| Self::argument_is_plain_read(&assoc.value()))
                })
            }),
            _ => false,
        }
    }

    /// Records a call on a method reference that kept no arguments or block, when they carry
    /// something a replay could use: a literal block or an argument with a type.
    pub(in crate::inference) fn note_reference_call_shape_drop(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        receiver_type: &Type,
        result: &Type,
        scope: &Scope,
    ) {
        if self.replaying_method_body
            || self.active_method_body.is_none()
            || (Self::is_concrete(result) && !Self::type_contains_untyped(result))
            // A replay reads the class of a module's `self` no better than the first pass.
            || TypeRegistry::type_waits_on_module_self_class(receiver_type)
        {
            return;
        }
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        // Another file may type the receiver, or define the method on a receiver known here.
        if !Self::type_contains_method_reference(receiver_type)
            && !self.call_waits_for_definition(receiver_type, &method_name)
        {
            return;
        }
        let has_block = call_node
            .block()
            .is_some_and(|block| block.as_block_node().is_some());
        let has_arguments = call_node
            .arguments()
            .is_some_and(|arguments| arguments.arguments().iter().next().is_some());
        if !has_block && !has_arguments {
            return;
        }
        // A relation query (`where(user: user)`) returns the same shape whatever plain reads it
        // takes, so a replay with the merged files can type it.
        let relation_query = self.rails_feature_enabled()
            && crate::rails::relation_api::result_ignores_arguments(&method_name);
        let informative = has_block
            || call_node.arguments().is_some_and(|arguments| {
                arguments.arguments().iter().any(|argument| {
                    Self::argument_type_is_known(&argument, scope)
                        || (relation_query && Self::argument_is_plain_read(&argument))
                })
            });
        if !informative {
            return;
        }
        let call = ReferenceCall {
            receiver: receiver_type.clone(),
            method: Sym::new(&method_name),
            untyped: Self::type_contains_untyped(result),
        };
        let Some(body) = self.active_method_body.as_mut() else {
            return;
        };
        if !body.shape_lost_on_references.contains(&call) {
            body.shape_lost_on_references.push(call);
        }
    }

    /// The lost calls a replay can improve the return with: one that gave `untyped` when the
    /// return holds `untyped`, or one whose reference is still in the return.
    pub(in crate::inference) fn reference_calls_reaching_return(
        mut calls: Vec<ReferenceCall>,
        return_type: &Type,
    ) -> Vec<ReferenceCall> {
        if calls.is_empty() {
            return calls;
        }
        let return_has_untyped = Self::type_contains_untyped(return_type);
        calls.retain(|call| {
            if call.untyped {
                return return_has_untyped;
            }
            let reference = Type::ReceiverMethodRef(Box::new(call.receiver.clone()), call.method);
            Self::type_contains_part(return_type, &reference)
        });
        calls
    }

    /// Whether `needle` appears in `ty`, including inside the containers and references that
    /// carry a value on (`[x]`, `x?`, `x.foo`).
    fn type_contains_part(ty: &Type, needle: &Type) -> bool {
        if ty == needle {
            return true;
        }
        let contains = |inner: &Type| Self::type_contains_part(inner, needle);
        match ty {
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(contains)
            }
            Type::Array(Some(inner))
            | Type::ReceiverMethodRef(inner, _)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => contains(inner),
            Type::Hash(key, value) => {
                key.as_deref().is_some_and(contains) || value.as_deref().is_some_and(contains)
            }
            Type::Record(fields) => fields.iter().any(|field| contains(&field.value)),
            Type::Generic { args, .. } => args.iter().any(contains),
            Type::Proc(proc_type) => contains(&proc_type.return_type),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => contains(receiver) || contains(result),
            _ => false,
        }
    }

    /// A reference to a method's return (`helper`, `Other.make`), which another file may answer.
    /// A call on a parameter alone (`param.make`) waits for the callers instead.
    fn type_contains_method_reference(ty: &Type) -> bool {
        match ty {
            Type::MethodReturnRef(..) | Type::BlockCallRef(..) => true,
            Type::ReceiverMethodRef(receiver, _) => match receiver.as_ref() {
                Type::ParamRef(_) | Type::KeywordParamRef(_) | Type::IvarRef(_) => false,
                Type::ReceiverMethodRef(..) | Type::Union(_) => {
                    Self::type_contains_method_reference(receiver)
                }
                _ => true,
            },
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_contains_method_reference)
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => Self::type_contains_method_reference(inner),
            Type::DeferredSafeNavigation(receiver, _) => {
                Self::type_contains_method_reference(receiver)
            }
            _ => false,
        }
    }

    /// `untyped`, or a method's return that is not known yet anywhere in the type. A call on a
    /// parameter waits for the callers instead, so it does not count.
    pub(in crate::inference) fn type_waits_on_method_return(ty: &Type) -> bool {
        match ty {
            Type::Untyped | Type::MethodReturnRef(..) | Type::BlockYieldRef(..) => true,
            Type::ReceiverMethodRef(receiver, _) => match receiver.as_ref() {
                Type::ParamRef(_) | Type::KeywordParamRef(_) | Type::IvarRef(_) => false,
                Type::ReceiverMethodRef(..) | Type::Union(_) => {
                    Self::type_waits_on_method_return(receiver)
                }
                _ => true,
            },
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Self::type_waits_on_method_return)
            }
            Type::Array(Some(inner))
            | Type::SplatRef(inner)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner) => Self::type_waits_on_method_return(inner),
            Type::Hash(key, value) => [key, value]
                .into_iter()
                .flatten()
                .any(|part| Self::type_waits_on_method_return(part)),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_waits_on_method_return(&field.value)),
            Type::Generic { args, .. } => args.iter().any(Self::type_waits_on_method_return),
            Type::Proc(proc_type) => Self::type_waits_on_method_return(&proc_type.return_type),
            Type::DeferredSafeNavigation(receiver, result) => {
                Self::type_waits_on_method_return(receiver)
                    || Self::type_waits_on_method_return(result)
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn receiver_union_flags(ty: &Type) -> (bool, bool) {
        let Type::Union(parts) = ty else {
            return (false, false);
        };
        let mut has_unknown = false;
        let mut has_deferred = false;
        for part in parts {
            has_unknown |= *part == Type::Untyped || matches!(part, Type::Todo | Type::Top);
            has_deferred |= Self::is_unresolved_receiver(part) && *part != Type::Untyped;
            if matches!(part, Type::Union(_)) {
                let (nested_unknown, nested_deferred) = Self::receiver_union_flags(part);
                has_unknown |= nested_unknown;
                has_deferred |= nested_deferred;
            }
            if has_unknown && has_deferred {
                break;
            }
        }
        (has_unknown, has_deferred)
    }

    pub(in crate::inference) fn deferred_method_call_for_receiver_union(
        receiver_type: &Type,
        method_name: &str,
    ) -> Type {
        match receiver_type {
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| Self::deferred_method_call_for_receiver_union(part, method_name))
                    .collect(),
            ),
            _ => Type::ReceiverMethodRef(Box::new(receiver_type.clone()), Sym::new(method_name)),
        }
    }

    /// A block on a parameter's element iterator sees one element of the argument. The
    /// caller's argument decides it, so a yield of that element names it by reference.
    pub(in crate::inference) fn deferred_receiver_element_block_param_types(
        receiver_type: &Type,
        method_name: &str,
        param_count: usize,
    ) -> Option<Vec<Type>> {
        let first_param_only = matches!(method_name, "each_with_index" | "each_with_object");
        let single_param = matches!(
            method_name,
            "each"
                | "map"
                | "collect"
                | "flat_map"
                | "select"
                | "filter"
                | "reject"
                | "filter_map"
                | "find"
                | "detect"
                | "any?"
                | "all?"
                | "none?"
        );
        if !Self::is_deferred_ref_receiver(receiver_type)
            || param_count == 0
            || !(single_param && param_count == 1 || first_param_only)
        {
            return None;
        }
        let element = Type::PatternIndexRef(
            Box::new(Type::PatternRestRef(Box::new(receiver_type.clone()))),
            0,
        );
        let mut types = vec![Type::Untyped; param_count];
        types[0] = element;
        Some(types)
    }

    fn is_deferred_ref_receiver(ty: &Type) -> bool {
        matches!(ty, Type::ParamRef(_) | Type::KeywordParamRef(_))
    }

    pub(in crate::inference) fn block_is_identity_of_first_param(
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        let Some(body) = block.body() else {
            return false;
        };
        let Some(statements) = body.as_statements_node() else {
            return false;
        };
        let stmts: Vec<_> = statements.body().iter().collect();
        let [only] = stmts.as_slice() else {
            return false;
        };
        let Some(read) = only.as_local_variable_read_node() else {
            return false;
        };
        let read_name = String::from_utf8_lossy(read.name().as_slice()).to_string();
        match block.parameters() {
            Some(params_node) => {
                if let Some(np) = params_node.as_numbered_parameters_node() {
                    return np.maximum() == 1 && read_name == "_1";
                }
                if params_node.as_it_parameters_node().is_some() {
                    return read_name == "it";
                }
                if !Self::block_has_only_plain_required_params(&params_node) {
                    return false;
                }
                let named =
                    Self::extract_block_required_param_infos_from_source(block, parse_result);
                matches!(named.as_slice(), [(name, _, _)] if *name == read_name)
            }
            None => false,
        }
    }

    pub(in crate::inference) fn resolve_deferred_structural_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::is_deferred_ref_receiver(receiver_type) {
            return None;
        }
        let arg_count = Self::call_node_positional_arg_count(call_node);
        let block = call_node.block().and_then(|raw| raw.as_block_node());
        match method_name {
            "[]" if arg_count == 1 && call_node.block().is_none() => {
                let first_arg = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())?;
                let arg_type = self.infer_node_type(class_name, &first_arg, parse_result, scope);
                match arg_type {
                    Type::LiteralSymbol(name) => Some(Type::PatternKeyRef(
                        Box::new(receiver_type.clone()),
                        Box::new(RecordKey::Symbol(name.as_str().to_string())),
                    )),
                    Type::LiteralString(value) => Some(Type::PatternKeyRef(
                        Box::new(receiver_type.clone()),
                        Box::new(RecordKey::String(value)),
                    )),
                    Type::LiteralInteger(index) if index >= 0 => Some(Type::PatternIndexRef(
                        Box::new(receiver_type.clone()),
                        index as usize,
                    )),
                    _ => None,
                }
            }
            "first" if arg_count == 0 && call_node.block().is_none() => {
                Some(Type::from_type_vec(vec![
                    Type::PatternIndexRef(Box::new(receiver_type.clone()), 0),
                    Type::Nil,
                ]))
            }
            "map" | "collect" if arg_count == 0 => {
                let block = block?;
                if Self::block_is_identity_of_first_param(&block, parse_result) {
                    return Some(Type::Array(Some(Box::new(Type::PatternIndexRef(
                        Box::new(receiver_type.clone()),
                        0,
                    )))));
                }
                let (block_return, control_type) = self.infer_block_return_with_unknown_params(
                    class_name,
                    &block,
                    parse_result,
                    scope,
                );
                if control_type.is_some() {
                    return None;
                }
                if block_return == Type::Untyped || !Self::is_concrete(&block_return) {
                    return None;
                }
                Some(Type::Array(Some(Box::new(block_return))))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_method_on_call(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Type {
        if let Some(result) =
            self.active_record_grouped_calculation_return(receiver_type, method_name, call_node)
        {
            return result;
        }
        let result = self.resolve_method_on_type(receiver_type, method_name);
        if method_name == "tag"
            && call_node
                .arguments()
                .is_some_and(|arguments| arguments.arguments().iter().next().is_some())
            && matches!(
                &result,
                Type::Class(class_name)
                    if class_name.as_str() == "ActionView::Helpers::TagHelper::TagBuilder"
            )
        {
            Type::String
        } else {
            result
        }
    }

    /// A calculation on a grouped relation returns a Hash from the group keys to the values.
    pub(in crate::inference) fn active_record_grouped_calculation_return(
        &self,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Option<Type> {
        let value = match method_name {
            "count" => Type::Integer,
            "sum" | "average" | "minimum" | "maximum" | "calculate" => Type::Untyped,
            _ => return None,
        };
        (self.rails_feature_enabled()
            && Self::active_record_relation_element_type(receiver_type).is_some()
            && call_node.block().is_none()
            && call_node
                .receiver()
                .is_some_and(Self::call_chain_has_active_record_group))
        .then(|| Type::Hash(Some(Box::new(Type::Untyped)), Some(Box::new(value))))
    }

    fn call_chain_has_active_record_group(node: Node<'_>) -> bool {
        let Some(call) = node.as_call_node() else {
            return false;
        };
        let method_name = call.name().as_slice();
        if matches!(method_name, b"group" | b"regroup") {
            return true;
        }
        if !matches!(
            method_name,
            b"all"
                | b"where"
                | b"rewhere"
                | b"not"
                | b"or"
                | b"and"
                | b"merge"
                | b"order"
                | b"reorder"
                | b"limit"
                | b"offset"
                | b"having"
                | b"joins"
                | b"left_outer_joins"
                | b"includes"
                | b"eager_load"
                | b"preload"
                | b"references"
        ) {
            return false;
        }
        call.receiver()
            .is_some_and(Self::call_chain_has_active_record_group)
    }
}
