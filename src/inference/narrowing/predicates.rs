//! Narrowing from predicate methods and case equality.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// Narrowing a source `===` proves about its argument: the def must be a single expression
    /// narrowing its only parameter. The result's subject is that parameter.
    pub(in crate::inference) fn source_case_equality_guard(
        &mut self,
        target_name: &str,
        argument_type: &Type,
        scope: &Scope,
    ) -> Option<CondNarrowing> {
        if self.in_source_case_equality_guard
            || self.active_refinement_overrides_instance_method("Class", "===", scope)
            || self.external_method_call_has_user_source_definition(target_name, "===", true)
        {
            return None;
        }
        let (owner, is_singleton) = self
            .registry
            .resolve_method_call_owners(target_name, "===", true)
            .into_iter()
            .next()?;
        let source = self
            .source_case_equality_defs
            .get(&(owner.clone(), is_singleton))?
            .clone();
        let parse_result = ruby_prism::parse(source.as_bytes());
        let root = parse_result.node();
        let program = root.as_program_node()?;
        let statements = program.statements().body();
        let def_node = statements.iter().next()?.as_def_node()?;
        let param_name = Self::single_required_param_name(&def_node)?;
        let body = def_node.body()?;
        let mut body_statements = body.as_statements_node()?.body().iter();
        let predicate = body_statements.next()?;
        if body_statements.next().is_some() {
            return None;
        }

        let mut guard_scope = Scope {
            singleton_dispatch: is_singleton,
            ..Scope::default()
        };
        guard_scope.set(&param_name, argument_type.clone());
        self.in_source_case_equality_guard = true;
        let narrowing = self.extract_condition_narrowing(
            &owner,
            &predicate,
            &parse_result,
            &guard_scope,
            false,
        );
        self.in_source_case_equality_guard = false;
        narrowing.filter(|narrowing| {
            matches!(&narrowing.subject, NarrowSubject::Local(name) if *name == param_name)
        })
    }

    pub(in crate::inference) fn record_source_predicate_effect(
        &mut self,
        owner: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        in_conditional: bool,
    ) {
        let truthy_params = if in_conditional {
            Vec::new()
        } else {
            Self::source_predicate_truthy_params(def_node)
        };
        if truthy_params.is_empty() && self.source_predicate_effects.is_empty() {
            return;
        }
        let key = (
            owner.to_string(),
            String::from_utf8_lossy(def_node.name().as_slice()).to_string(),
        );
        if let Some(effect) = self.source_predicate_effects.get_mut(&key) {
            *effect = None;
            return;
        }
        if truthy_params.is_empty() {
            return;
        }
        let loc = offset_to_location(parse_result.source(), def_node.location().start_offset());
        self.source_predicate_effects.insert(
            key,
            Some(SourcePredicateEffect {
                def_loc: loc,
                truthy_params,
            }),
        );
    }

    /// Required parameters a truthy result proves truthy: each has a `return` of `nil` or
    /// `false` unless it is truthy, with no earlier `return`, and is never reassigned.
    fn source_predicate_truthy_params(def_node: &ruby_prism::DefNode<'_>) -> Vec<usize> {
        let Some(params) = def_node.parameters() else {
            return Vec::new();
        };
        if params.optionals().iter().next().is_some()
            || params.rest().is_some()
            || params.posts().iter().next().is_some()
            || params.keywords().iter().next().is_some()
            || params.keyword_rest().is_some()
        {
            return Vec::new();
        }
        let Some(names) = params
            .requireds()
            .iter()
            .map(|param| {
                param
                    .as_required_parameter_node()
                    .map(|param| String::from_utf8_lossy(param.name().as_slice()).to_string())
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Vec::new();
        };
        let Some(body) = def_node.body() else {
            return Vec::new();
        };
        let Some(statements) = body.as_statements_node() else {
            return Vec::new();
        };
        let mut truthy_params = Vec::new();
        for statement in statements.body().iter() {
            if let Some(name) = Self::falsy_return_guard_local(&statement) {
                if let Some(index) = names.iter().position(|param| *param == name) {
                    truthy_params.push(index);
                }
                continue;
            }
            if block_flow::contains_return(&statement) {
                break;
            }
        }
        if truthy_params.is_empty() {
            return truthy_params;
        }
        let written = block_flow::assigned_local_names(&body);
        truthy_params.retain(|index| !written.contains(&names[*index]));
        truthy_params
    }

    /// The local `x` of `return false unless x` (or `return` / `return nil`).
    fn falsy_return_guard_local(statement: &Node<'_>) -> Option<String> {
        let unless_node = statement.as_unless_node()?;
        if unless_node.else_clause().is_some() {
            return None;
        }
        let read = unless_node.predicate().as_local_variable_read_node()?;
        if read.depth() != 0 {
            return None;
        }
        let mut body = unless_node.statements()?.body().iter();
        let return_node = body.next()?.as_return_node()?;
        if body.next().is_some() {
            return None;
        }
        if let Some(arguments) = return_node.arguments() {
            let mut values = arguments.arguments().iter();
            let value = values.next()?;
            if values.next().is_some()
                || !matches!(value, Node::NilNode { .. } | Node::FalseNode { .. })
            {
                return None;
            }
        }
        Some(String::from_utf8_lossy(read.name().as_slice()).to_string())
    }

    /// Narrows local arguments of a truthy self call to a source predicate defined in this file
    /// that no subclass, prepended module, or refinement replaces.
    pub(in crate::inference) fn apply_source_predicate_effect(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        target_scope: &mut Scope,
    ) {
        let Some(call) = predicate.as_call_node() else {
            return;
        };
        if call.receiver().is_some()
            || call.block().is_some()
            || target_scope.singleton_dispatch
            || target_scope.self_override.is_some()
        {
            return;
        }
        let Some(arguments) = call.arguments() else {
            return;
        };
        let method_name = String::from_utf8_lossy(call.name().as_slice()).to_string();
        let Some(Some(effect)) = self
            .source_predicate_effects
            .get(&(class_name.to_string(), method_name.clone()))
        else {
            return;
        };
        let (loc, truthy_params) = (effect.def_loc, effect.truthy_params.clone());
        // Subclasses and modules defined later in the file are known only after collection.
        if !self.source_predicate_narrowing_enabled {
            if let Some(body) = self.active_method_body.as_mut() {
                body.has_source_predicate_call = true;
            }
            return;
        }
        let is_stable = self
            .registry
            .lookup_method_def(class_name, &method_name, false)
            .is_some_and(|method| method.loc == Some(loc))
            && self
                .registry
                .class_data_for(class_name)
                .is_some_and(|class| !class.is_module)
            && self
                .registry
                .resolve_method_call_owners(class_name, &method_name, false)
                .first()
                .is_some_and(|(owner, singleton)| owner == class_name && !singleton)
            && !self
                .registry
                .method_is_aliased(class_name, &method_name, false)
            && self
                .registry
                .subclasses_inherit_method_from(class_name, &method_name, class_name)
            && !self.active_refinement_overrides_instance_method(
                class_name,
                &method_name,
                target_scope,
            );
        if !is_stable {
            return;
        }
        let arguments: Vec<Node<'_>> = arguments.arguments().iter().collect();
        if arguments.iter().any(|argument| {
            matches!(
                argument,
                Node::SplatNode { .. }
                    | Node::KeywordHashNode { .. }
                    | Node::BlockArgumentNode { .. }
                    | Node::ForwardingArgumentsNode { .. }
            )
        }) {
            return;
        }
        for index in truthy_params {
            let Some(name) = arguments
                .get(index)
                .and_then(|argument| Self::extract_local_var_name_in_scope(argument, target_scope))
            else {
                continue;
            };
            let Some(current) = target_scope.get(&name) else {
                continue;
            };
            let truthy = if Self::contains_unresolved_ref(current) {
                Self::deferred_truthy_only(current)
            } else {
                let current = self.resolve_narrowing_input_type(class_name, target_scope, current);
                Self::truthy_only(&current)
            };
            if let Some(truthy) = truthy {
                target_scope.narrow_subject(&NarrowSubject::Local(name), truthy);
            }
        }
    }

    fn single_required_param_name(def_node: &ruby_prism::DefNode<'_>) -> Option<String> {
        let params = def_node.parameters()?;
        let mut requireds = params.requireds().iter();
        let only = requireds.next()?.as_required_parameter_node()?;
        (requireds.next().is_none()
            && params.optionals().iter().next().is_none()
            && params.rest().is_none()
            && params.posts().iter().next().is_none()
            && params.keywords().iter().next().is_none()
            && params.keyword_rest().is_none()
            && params.block().is_none())
        .then(|| String::from_utf8_lossy(only.name().as_slice()).to_string())
    }

    pub(in crate::inference) fn extract_if_node_narrowing(
        &mut self,
        class_name: &str,
        if_node: &ruby_prism::IfNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        allow_pattern_matching: bool,
    ) -> Option<CondNarrowing> {
        let narrowing = self.extract_condition_narrowing(
            class_name,
            &if_node.predicate(),
            parse_result,
            scope,
            allow_pattern_matching,
        );
        if narrowing.is_some() {
            return narrowing;
        }

        let predicate = if_node.predicate();
        let call = predicate.as_call_node()?;
        if call.name().as_slice() != b"===" || !Self::is_postfix_local_assignment(if_node) {
            return None;
        }
        self.extract_class_case_equality_narrowing(class_name, &call, scope)
    }

    fn is_postfix_local_assignment(if_node: &ruby_prism::IfNode<'_>) -> bool {
        if_node
            .if_keyword_loc()
            .is_some_and(|keyword| keyword.start_offset() > if_node.location().start_offset())
            && if_node.statements().is_some_and(|statements| {
                statements
                    .body()
                    .iter()
                    .any(|statement| matches!(statement, Node::LocalVariableWriteNode { .. }))
            })
    }

    pub(in crate::inference) fn uses_standard_class_case_equality(
        &mut self,
        class_name: &str,
    ) -> bool {
        self.ensure_class_available("Class");
        self.ensure_class_available("Module");
        if self.external_has_user_base_case_equality_override()
            || self.external_method_call_has_user_source_definition(class_name, "===", true)
        {
            return false;
        }
        let Some((owner, is_singleton)) = self
            .registry
            .resolve_method_call_owners(class_name, "===", true)
            .into_iter()
            .next()
        else {
            return false;
        };
        let method_rbs = self
            .registry
            .lookup_method_def("Module", "===", false)
            .is_some_and(|method| method.origin.is_rbs_file_source());
        owner == "Module" && !is_singleton && method_rbs
    }

    pub(in crate::inference) fn uses_standard_class_case_equality_in_scope(
        &mut self,
        class_name: &str,
        scope: &Scope,
    ) -> bool {
        self.ensure_class_available("Class");
        self.ensure_class_available("Module");
        !self.active_refinement_overrides_instance_method("Class", "===", scope)
            && self.uses_standard_class_case_equality(class_name)
    }

    pub(in crate::inference) fn external_has_user_base_case_equality_override(&self) -> bool {
        self.registry.has_source_base_case_equality_override()
            || self.external_rbs.is_some_and(|external| {
                external.has_source_base_case_equality_override()
                    || ["Module", "Class"].into_iter().any(|owner| {
                        external.method_call_has_user_source_definition(owner, "===", false)
                            || external
                                .lookup_method_def(owner, "===", false)
                                .is_some_and(|method| !method.origin.is_rbs_file_source())
                    })
            })
    }

    pub(in crate::inference) fn external_method_call_has_user_source_definition(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> bool {
        self.external_rbs.is_some_and(|external| {
            external.method_call_has_user_source_definition(
                class_name,
                method_name,
                method_is_singleton,
            )
        })
    }

    pub(in crate::inference) fn has_user_numeric_case_equality_override(&self) -> bool {
        self.registry.has_source_numeric_case_equality_override()
            || self.external_rbs.is_some_and(|external| {
                external.has_source_numeric_case_equality_override() || {
                    let direct_override = [
                        "Integer",
                        "Float",
                        "Numeric",
                        "Rational",
                        "Complex",
                        "Object",
                        "Kernel",
                        "BasicObject",
                    ]
                    .into_iter()
                    .any(|owner| {
                        ["===", "=="].into_iter().any(|method_name| {
                            external
                                .lookup_method_def(owner, method_name, false)
                                .is_some_and(|method| !method.origin.is_rbs_file_source())
                        })
                    });
                    direct_override
                        || ["Integer", "Float"].into_iter().any(|class_name| {
                            ["===", "=="].into_iter().any(|method_name| {
                                external.method_call_has_user_source_definition(
                                    class_name,
                                    method_name,
                                    false,
                                )
                            })
                        })
                }
            })
    }

    pub(in crate::inference) fn extract_predicate_method_narrowing(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        scope: &Scope,
    ) -> Option<CondNarrowing> {
        if call.arguments().is_some() || call.block().is_some() {
            return None;
        }
        let subject = Self::extract_narrow_subject_in_scope(&call.receiver()?, scope)?;
        let method = String::from_utf8_lossy(call.name().as_slice()).to_string();
        let current = self.resolve_subject_input_type(class_name, scope, &subject)?;
        let Type::Union(parts) = &current else {
            return None;
        };
        if parts.len() < 2 {
            return None;
        }
        let member_count = parts.len();

        let mut then_members: Vec<Type> = Vec::new();
        let mut else_members: Vec<Type> = Vec::new();
        let mut saw_literal = false;
        for member in parts {
            match self.declared_predicate_return(member, &method) {
                Some(r) => {
                    let always_truthy = Self::falsy_only(&r).is_none();
                    let always_falsy = Self::truthy_only(&r).is_none();
                    if always_truthy || always_falsy {
                        saw_literal = true;
                    }
                    if !always_falsy {
                        then_members.push(member.clone());
                    }
                    if !always_truthy {
                        else_members.push(member.clone());
                    }
                }
                // A member with an unknown return type is kept in both branches (conservative).
                None => {
                    then_members.push(member.clone());
                    else_members.push(member.clone());
                }
            }
        }

        if !saw_literal {
            return None;
        }

        let side_type = |members: Vec<Type>| -> Option<Type> {
            if members.is_empty() || members.len() == member_count {
                None
            } else {
                Some(Type::from_type_vec_preserve_untyped(members))
            }
        };
        let then_ty = side_type(then_members);
        let else_ty = side_type(else_members);
        if then_ty.is_none() && else_ty.is_none() {
            return None;
        }
        Some(CondNarrowing {
            subject,
            then_ty,
            else_ty,
        })
    }

    fn declared_predicate_return(&mut self, member: &Type, method: &str) -> Option<Type> {
        let class_name = match member {
            Type::Integer | Type::LiteralInteger(_) => "Integer",
            Type::Float | Type::LiteralFloat(_) => "Float",
            Type::String | Type::LiteralString(_) => "String",
            Type::Symbol | Type::LiteralSymbol(_) => "Symbol",
            Type::True => "TrueClass",
            Type::False => "FalseClass",
            Type::Nil => "NilClass",
            Type::Array(_) | Type::Tuple(_) => "Array",
            Type::Hash(_, _) | Type::Record(_) => "Hash",
            Type::Class(name) => Self::class_type_base_name(name),
            Type::Generic { base, .. } => base.as_str(),
            Type::Singleton(name) => name.as_str(),
            _ => return None,
        };
        self.ensure_external_class(class_name);
        let sig = self.registry.lookup_method_sig(class_name, method)?;
        (!Self::contains_unresolved_ref(&sig.return_type)).then_some(sig.return_type)
    }

    pub(in crate::inference) fn contains_unresolved_ref(ty: &Type) -> bool {
        match ty {
            Type::Union(parts) => parts.iter().any(Self::contains_unresolved_ref),
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::BlockReturnRef
            | Type::PatternIndexRef(_, _)
            | Type::PatternRestRef(_)
            | Type::PatternTrailingRef(_, _)
            | Type::BlockYieldRef(_, _)
            | Type::PatternKeyRef(_, _)
            | Type::PatternKeyRestRef(_, _)
            | Type::ReceiverMethodRef(_, _)
            | Type::DeferredSafeNavigation(_, _)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_)
            | Type::SplatRef(_) => true,
            _ => false,
        }
    }
}
