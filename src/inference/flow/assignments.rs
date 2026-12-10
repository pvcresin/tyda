//! Multiple, operator, and conditional assignments.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn operator_name_from_range(
        &self,
        parse_result: &ParseResult<'_>,
        start: usize,
        end: usize,
    ) -> String {
        String::from_utf8_lossy(&parse_result.source()[start..end]).to_string()
    }

    pub(in crate::inference) fn process_multi_write(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let mw = node.as_multi_write_node().expect("must be MultiWriteNode");
        let value = mw.value();

        let rhs_type =
            self.extract_rhs_destructurable_type(class_name, &value, parse_result, scope);
        let rhs_type = self.resolve_receiver_method_refs_for_destructuring(&rhs_type);

        let lefts: Vec<_> = mw.lefts().iter().collect();
        let rights: Vec<_> = mw.rights().iter().collect();
        let has_splat =
            mw.rest().is_some() && !matches!(mw.rest().unwrap(), Node::ImplicitRestNode { .. });

        for (i, target) in lefts.iter().enumerate() {
            let (present, may_be_missing) =
                Self::destructured_leading_slot(&rhs_type, i, lefts.len(), rights.len());
            let ty = Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
            self.assign_multi_target(class_name, target, ty, parse_result, scope);
        }

        if has_splat {
            let rest_node = mw.rest().unwrap();
            let rest_type = Self::destructured_rest_type(&rhs_type, lefts.len(), rights.len());

            if let Node::SplatNode { .. } = &rest_node {
                let splat = rest_node.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    self.assign_multi_target(class_name, &expr, rest_type, parse_result, scope);
                }
            }
        }

        for (i, target) in rights.iter().enumerate() {
            let (present, may_be_missing) =
                Self::destructured_trailing_slot(&rhs_type, i, lefts.len(), rights.len());
            let ty = Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
            self.assign_multi_target(class_name, target, ty, parse_result, scope);
        }

        rhs_type
    }

    fn extract_rhs_destructurable_type(
        &mut self,
        class_name: &str,
        value: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        match value {
            Node::ArrayNode { .. } => {
                let array_node = value.as_array_node().expect("must be ArrayNode");
                let element_count = array_node.elements().iter().count();
                let mut elem_types = Vec::new();
                for elem in array_node.elements().iter() {
                    let expanded = if let Node::SplatNode { .. } = &elem {
                        let splat = elem.as_splat_node().expect("must be SplatNode");
                        if let Some(expr) = splat.expression() {
                            let inner =
                                self.infer_node_type(class_name, &expr, parse_result, scope);
                            let unknown_length = matches!(inner, Type::Array(_))
                                || Self::destructuring_base_shape_unknown(&inner);
                            // `a, b = *xs` destructures `xs` itself.
                            if element_count == 1 && unknown_length {
                                return inner;
                            }
                            if unknown_length {
                                return self.infer_node_type(
                                    class_name,
                                    value,
                                    parse_result,
                                    scope,
                                );
                            }
                            match inner {
                                Type::Tuple(elems) => elems,
                                Type::Nil => Vec::new(),
                                _ => vec![inner],
                            }
                        } else {
                            vec![Type::Untyped]
                        }
                    } else {
                        vec![self.infer_node_type(class_name, &elem, parse_result, scope)]
                    };
                    elem_types.extend(expanded);
                }
                Type::Tuple(elem_types)
            }
            _ => self.infer_node_type(class_name, value, parse_result, scope),
        }
    }

    pub(in crate::inference) fn assign_multi_target(
        &mut self,
        class_name: &str,
        target: &Node<'_>,
        ty: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        match target {
            Node::LocalVariableTargetNode { .. } => {
                let target_node = target
                    .as_local_variable_target_node()
                    .expect("must be LocalVariableTargetNode");
                let name = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                scope.set(&name, ty);
            }
            Node::InstanceVariableTargetNode { .. } => {
                let target_node = target
                    .as_instance_variable_target_node()
                    .expect("must be InstanceVariableTargetNode");
                let name = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                let ty = Self::ivar_value_outside_initialize(scope, ty);
                let span = Self::fact_span(&target_node.location());
                self.add_instance_ivar_write(class_name, &name, ty, span);
                // A multiple/destructuring assignment changes the value, so in addition to this
                // ivar's fact, conservatively discard the fact for any method name whose backing ivar is statically unknown.
                scope.invalidate_self_facts_for_ivar_write(&name);
            }
            Node::ClassVariableTargetNode { .. } => {
                let target_node = target
                    .as_class_variable_target_node()
                    .expect("must be ClassVariableTargetNode");
                let name = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                self.record_class_variable(class_name, &name, ty);
            }
            Node::GlobalVariableTargetNode { .. } => {
                let target_node = target
                    .as_global_variable_target_node()
                    .expect("must be GlobalVariableTargetNode");
                let name = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                self.record_global_variable(&name, ty);
            }
            Node::ConstantTargetNode { .. } => {
                let target_node = target
                    .as_constant_target_node()
                    .expect("must be ConstantTargetNode");
                let name = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                self.set_constant_value(class_name, &name, ty, None, ConstantAlias::None);
            }
            Node::ConstantPathTargetNode { .. } => {
                let path = String::from_utf8_lossy(target.location().as_slice()).to_string();
                self.set_constant_path_value(class_name, &path, ty, None, ConstantAlias::None);
            }
            Node::CallTargetNode { .. } => {
                let target_node = target
                    .as_call_target_node()
                    .expect("must be CallTargetNode");
                let receiver = target_node.receiver();
                let receiver_type =
                    self.infer_node_type(class_name, &receiver, parse_result, scope);
                let writer = String::from_utf8_lossy(target_node.name().as_slice()).to_string();
                self.record_desugared_call_site(
                    class_name,
                    &receiver,
                    &receiver_type,
                    &writer,
                    vec![ty],
                    scope,
                );
            }
            Node::IndexTargetNode { .. } => {
                let target_node = target
                    .as_index_target_node()
                    .expect("must be IndexTargetNode");
                let receiver = target_node.receiver();
                let receiver_type =
                    self.infer_node_type(class_name, &receiver, parse_result, scope);
                let mut arg_types: Vec<Type> = target_node
                    .arguments()
                    .map(|args| {
                        args.arguments()
                            .iter()
                            .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
                            .collect()
                    })
                    .unwrap_or_default();
                let key_type = arg_types.first().cloned();
                arg_types.push(ty.clone());
                self.record_desugared_call_site(
                    class_name,
                    &receiver,
                    &receiver_type,
                    "[]=",
                    arg_types,
                    scope,
                );
                self.apply_index_write_side_effect_with_key_type(
                    class_name,
                    Some(receiver),
                    target_node.arguments(),
                    key_type,
                    ty,
                    parse_result,
                    scope,
                );
            }
            Node::MultiTargetNode { .. } => {
                let mt = target
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                let left_count = mt.lefts().iter().count();
                let right_count = mt.rights().iter().count();
                for (i, sub_target) in mt.lefts().iter().enumerate() {
                    let (present, may_be_missing) =
                        Self::destructured_leading_slot(&ty, i, left_count, right_count);
                    let sub_ty =
                        Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
                    self.assign_multi_target(class_name, &sub_target, sub_ty, parse_result, scope);
                }
                if let Some(rest) = mt.rest()
                    && let Node::SplatNode { .. } = rest
                {
                    let splat = rest.as_splat_node().expect("must be SplatNode");
                    if let Some(expr) = splat.expression() {
                        let rest_ty = Self::destructured_rest_type(&ty, left_count, right_count);
                        self.assign_multi_target(class_name, &expr, rest_ty, parse_result, scope);
                    }
                }
                for (i, sub_target) in mt.rights().iter().enumerate() {
                    let (present, may_be_missing) =
                        Self::destructured_trailing_slot(&ty, i, left_count, right_count);
                    let sub_ty =
                        Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
                    self.assign_multi_target(class_name, &sub_target, sub_ty, parse_result, scope);
                }
            }
            _ => {}
        }
    }

    /// Records a call Ruby makes implicitly (`a.b, c[i] = ...` calls `b=` and `[]=`;
    /// `a.b += 1` calls `b=`) like an ordinary call, so its arguments reach the callee.
    fn record_desugared_call_site(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        receiver_type: &Type,
        method_name: &str,
        arg_types: Vec<Type>,
        scope: &Scope,
    ) {
        let Some(target_class) = self.type_to_class_name(receiver_type) else {
            return;
        };
        let method_is_singleton =
            Self::receiver_is_singleton_dispatch(receiver, scope.singleton_dispatch);
        let keyword_arg_types = HashMap::new();
        let caller_context = self.call_site_caller_context_for_target(TargetedCallSite {
            target_class: &target_class,
            method_name,
            method_is_singleton,
            caller_class: class_name,
            scope,
            arg_types: &arg_types,
            keyword_arg_types: &keyword_arg_types,
            block: &None,
        });
        self.record_inferred_call_site(
            &target_class,
            CallSite {
                method_name: method_name.into(),
                method_is_singleton,
                arg_types,
                keyword_arg_types: Default::default(),
                keyword_rest_shape: None,
                block: None,
                caller_context,
                open_splat: None,
                self_call: matches!(receiver, Node::SelfNode { .. }),
            },
        );
    }

    pub(in crate::inference) fn overwrite_definite_target_locals(
        &self,
        target: &Node<'_>,
        source: &Scope,
        destination: &mut Scope,
    ) {
        let mut local_names = Vec::new();
        Self::collect_target_local_names(target, &mut local_names);
        for name in local_names {
            if let Some(ty) = source.get(&name).cloned() {
                destination.set(&name, ty);
            }
        }
    }

    fn collect_target_local_names(target: &Node<'_>, out: &mut Vec<String>) {
        match target {
            Node::LocalVariableTargetNode { .. } => {
                let target_node = target
                    .as_local_variable_target_node()
                    .expect("must be LocalVariableTargetNode");
                out.push(String::from_utf8_lossy(target_node.name().as_slice()).to_string());
            }
            Node::MultiTargetNode { .. } => {
                let multi = target
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                for child in multi.lefts().iter() {
                    Self::collect_target_local_names(&child, out);
                }
                if let Some(rest) = multi.rest()
                    && let Node::SplatNode { .. } = rest
                {
                    let splat = rest.as_splat_node().expect("must be SplatNode");
                    if let Some(expr) = splat.expression() {
                        Self::collect_target_local_names(&expr, out);
                    }
                }
                for child in multi.rights().iter() {
                    Self::collect_target_local_names(&child, out);
                }
            }
            Node::SplatNode { .. } => {
                let splat = target.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    Self::collect_target_local_names(&expr, out);
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn infer_operator_write_result(
        &mut self,
        current_type: &Type,
        operator_name: &str,
        value_type: &Type,
    ) -> Type {
        let normalized = operator_name.strip_suffix('=').unwrap_or(operator_name);
        let method_name = match normalized {
            "+" | "-" | "*" | "/" | "%" | "**" | "&" | "|" | "^" | "<<" | ">>" => normalized,
            _ => return current_type.clone().union_with(value_type.clone()),
        };
        let resolved_current = self.resolve_receiver_method_refs(current_type);
        // An unknown argument adds elements of unknown type.
        if method_name == "+"
            && Self::is_unresolved_receiver(value_type)
            && Self::array_receiver_type(&resolved_current)
        {
            return Self::array_with_unknown_elements(resolved_current);
        }
        // `list += other` joins the elements, as `list + other` does.
        if method_name == "+"
            && matches!(resolved_current, Type::Tuple(_) | Type::Array(Some(_)))
            && matches!(value_type, Type::Tuple(_) | Type::Array(Some(_)))
            && !self
                .type_to_class_name(&resolved_current)
                .is_some_and(|class_name| {
                    self.instance_method_has_source_override(&class_name, method_name)
                })
        {
            let mut elems = Self::static_array_elements(&resolved_current)
                .unwrap_or_else(|| vec![Self::extract_element_type(&resolved_current)]);
            elems.extend(
                Self::static_array_elements(value_type)
                    .unwrap_or_else(|| vec![Self::extract_element_type(value_type)]),
            );
            return Type::Array(Some(Box::new(Self::cap_collection_growth_type(
                Type::from_type_vec(elems),
            ))));
        }
        let has_source_override =
            self.type_to_class_name(&resolved_current)
                .is_some_and(|class_name| {
                    self.instance_method_has_source_override(&class_name, method_name)
                });
        let resolved = if has_source_override {
            self.resolve_method_on_type(&resolved_current, method_name)
        } else {
            self.resolve_binary_op_via_overloads(
                &resolved_current,
                method_name,
                std::slice::from_ref(value_type),
            )
            .unwrap_or_else(|| self.resolve_method_on_type(&resolved_current, method_name))
        };
        if resolved == Type::Untyped {
            current_type.clone().union_with(value_type.clone())
        } else {
            resolved
        }
    }

    pub(in crate::inference) fn nilable_string_type() -> Type {
        Type::String.union_with(Type::Nil)
    }

    pub(in crate::inference) fn nilable_integer_type() -> Type {
        Type::Integer.union_with(Type::Nil)
    }

    fn infer_conditional_write_result(
        &mut self,
        current_type: &Type,
        value_type: &Type,
        kind: &str,
        operator_name: Option<&str>,
    ) -> Type {
        match kind {
            "or" => Self::infer_or_write_result(current_type, value_type),
            "and" => Self::infer_and_write_result(current_type, value_type),
            "operator" => self.infer_operator_write_result(
                current_type,
                operator_name.unwrap_or("="),
                value_type,
            ),
            _ => value_type.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_constant_name_write_result(
        &mut self,
        class_name: &str,
        const_name: &str,
        value_node: &Node<'_>,
        kind: &str,
        operator_name: Option<&str>,
        loc: Option<SourceLocation>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let current_type = self.resolve_constant_type_in_scope(const_name, class_name);
        let current_type = if matches!(current_type, Type::Untyped) {
            Type::Nil
        } else {
            current_type
        };
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        let result_type =
            self.infer_conditional_write_result(&current_type, &value_type, kind, operator_name);
        self.set_constant_value(
            class_name,
            const_name,
            result_type.clone(),
            loc,
            ConstantAlias::None,
        );
        result_type
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_constant_path_write_result(
        &mut self,
        class_name: &str,
        path: &str,
        value_node: &Node<'_>,
        kind: &str,
        operator_name: Option<&str>,
        loc: Option<SourceLocation>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let current_type = self.resolve_constant_type_in_scope(path, class_name);
        let current_type = if matches!(current_type, Type::Untyped) {
            Type::Nil
        } else {
            current_type
        };
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        let assigned_name = path.rsplit("::").next().unwrap_or(path);
        let value_type =
            self.forward_namespace_alias_type(assigned_name, value_node, parse_result, value_type);
        let alias = if kind == "assign" {
            self.constant_write_alias(class_name, value_node, &value_type, parse_result)
        } else {
            ConstantAlias::None
        };
        let result_type =
            self.infer_conditional_write_result(&current_type, &value_type, kind, operator_name);
        self.set_constant_path_value(class_name, path, result_type.clone(), loc, alias);
        result_type
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_global_write_result(
        &mut self,
        class_name: &str,
        name: &str,
        value_node: &Node<'_>,
        kind: &str,
        operator_name: Option<&str>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let current_type = self
            .current_global_variable_type(name)
            .unwrap_or(match kind {
                "or" | "and" => Type::Nil,
                _ => Type::Untyped,
            });
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        let result_type =
            self.infer_conditional_write_result(&current_type, &value_type, kind, operator_name);
        self.record_global_variable(name, result_type.clone());
        result_type
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_call_write_result(
        &mut self,
        class_name: &str,
        receiver: Option<Node<'_>>,
        read_name: &str,
        value_node: &Node<'_>,
        kind: &str,
        operator_name: Option<&str>,
        nilable: bool,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let receiver_type = receiver
            .as_ref()
            .map(|receiver| self.infer_node_type(class_name, receiver, parse_result, scope))
            .unwrap_or_else(|| scope.current_self_type(class_name));
        let current_type = self.resolve_method_on_type(&receiver_type, read_name);
        // `a.b ||= v` keeps a reader known only later; it adds nothing if it stays unknown.
        let later_reader = (kind == "or" && matches!(current_type, Type::ReceiverMethodRef(..)))
            .then(|| Type::OrWriteReader(Box::new(current_type.clone())));
        let current_type = if matches!(current_type, Type::ReceiverMethodRef(_, _) | Type::Untyped)
        {
            Type::Nil
        } else {
            current_type
        };
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        let result_type = match later_reader {
            Some(reader) => Type::from_type_vec_preserve_untyped(vec![reader, value_type.clone()]),
            None => {
                self.infer_conditional_write_result(&current_type, &value_type, kind, operator_name)
            }
        };
        let written_type = if kind == "operator" {
            result_type.clone()
        } else {
            value_type
        };
        if let Some(receiver) = receiver.as_ref() {
            self.record_desugared_call_site(
                class_name,
                receiver,
                &receiver_type,
                &format!("{read_name}="),
                vec![written_type],
                scope,
            );
        }
        if nilable {
            result_type.union_with(Type::Nil)
        } else {
            result_type
        }
    }

    pub(in crate::inference) fn infer_index_current_type(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        arg_nodes: &[Node<'_>],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let Some(key_node) = arg_nodes.first() else {
            return Type::Untyped;
        };
        match receiver_type {
            Type::Record(fields) => {
                if let Some(key) = Self::record_key_from_node(key_node) {
                    fields
                        .iter()
                        .find(|field| field.key == key)
                        .map(|field| field.value.clone())
                        .unwrap_or(Type::Nil)
                } else {
                    Type::from_type_vec_preserve_untyped(
                        fields.iter().map(|field| field.value.clone()).collect(),
                    )
                    .union_with(Type::Nil)
                }
            }
            Type::Hash(_, Some(value)) => (*value.clone()).union_with(Type::Nil),
            Type::Tuple(elems) => {
                let index_type = self.infer_node_type(class_name, key_node, parse_result, scope);
                match index_type {
                    Type::LiteralInteger(index) if index >= 0 => {
                        elems.get(index as usize).cloned().unwrap_or(Type::Nil)
                    }
                    Type::Integer => {
                        let mut parts = elems.clone();
                        parts.push(Type::Nil);
                        Type::from_type_vec_preserve_untyped(parts)
                    }
                    _ => Type::Untyped,
                }
            }
            Type::Array(Some(value)) => *value.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| {
                        self.infer_index_current_type(
                            class_name,
                            part,
                            arg_nodes,
                            parse_result,
                            scope,
                        )
                    })
                    .collect(),
            ),
            _ => self.resolve_method_on_type(receiver_type, "[]"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_index_write_result(
        &mut self,
        class_name: &str,
        receiver: Option<Node<'_>>,
        arguments: Option<ruby_prism::ArgumentsNode<'_>>,
        value_node: &Node<'_>,
        kind: &str,
        operator_name: Option<&str>,
        nilable: bool,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let receiver_type = receiver
            .as_ref()
            .map(|receiver| self.infer_node_type(class_name, receiver, parse_result, scope))
            .unwrap_or_else(|| scope.current_self_type(class_name));
        let arg_nodes: Vec<Node<'_>> = arguments
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        let current_type = self.infer_index_current_type(
            class_name,
            &receiver_type,
            &arg_nodes,
            parse_result,
            scope,
        );
        let current_type = if matches!(current_type, Type::ReceiverMethodRef(_, _) | Type::Untyped)
        {
            Type::Nil
        } else {
            current_type
        };
        let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
        let result_type =
            self.infer_conditional_write_result(&current_type, &value_type, kind, operator_name);

        if nilable {
            result_type.union_with(Type::Nil)
        } else {
            result_type
        }
    }

    pub(in crate::inference) fn infer_or_write_result(
        current_type: &Type,
        value_type: &Type,
    ) -> Type {
        let mut parts = Vec::new();
        if let Some(truthy) = Self::truthy_only(current_type) {
            parts.push(Self::refine_same_bare_class_type(truthy, value_type));
        }
        if Self::falsy_only(current_type).is_some() {
            parts.push(value_type.clone());
        }
        match parts.len() {
            0 => value_type.clone(),
            1 => parts.into_iter().next().unwrap(),
            _ => Type::from_type_vec_preserve_untyped(parts),
        }
    }

    fn refine_same_bare_class_type(current: Type, value_type: &Type) -> Type {
        fn same_bare(current: &str, candidate: &str) -> bool {
            !current.contains("::")
                && candidate
                    .rsplit("::")
                    .next()
                    .is_some_and(|bare| bare == current)
        }

        match current {
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .into_iter()
                    .map(|part| Self::refine_same_bare_class_type(part, value_type))
                    .collect(),
            ),
            Type::Class(current_name) => match value_type {
                Type::Class(value_name) if same_bare(&current_name, value_name) => {
                    value_type.clone()
                }
                _ => Type::Class(current_name),
            },
            Type::Singleton(current_name) => match value_type {
                Type::Singleton(value_name) if same_bare(&current_name, value_name) => {
                    value_type.clone()
                }
                _ => Type::Singleton(current_name),
            },
            _ => current,
        }
    }

    pub(in crate::inference) fn infer_and_write_result(
        current_type: &Type,
        value_type: &Type,
    ) -> Type {
        let mut parts = Vec::new();
        if let Some(falsy) = Self::falsy_only(current_type) {
            parts.push(falsy);
        }
        if Self::truthy_only(current_type).is_some() {
            parts.push(value_type.clone());
        }
        match parts.len() {
            0 => value_type.clone(),
            1 => parts.into_iter().next().unwrap(),
            _ => Type::from_type_vec_preserve_untyped(parts),
        }
    }
}
