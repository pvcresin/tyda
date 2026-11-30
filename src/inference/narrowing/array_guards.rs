//! Facts about array elements from guards such as `any?` and `empty?`.

use crate::inference::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ArrayGuardCondition {
    NonEmpty(ArrayGuardKey),
    ElementsOf(ArrayGuardKey, Type),
}

impl<'a> InferenceEngine<'a> {
    fn simple_array_guard_method_name(node: &Node<'_>) -> Option<String> {
        if let Some(parentheses) = node.as_parentheses_node() {
            let body = parentheses.body()?;
            let expression = if let Some(statements) = body.as_statements_node() {
                let mut nodes = statements.body().iter();
                let expression = nodes.next()?;
                if nodes.next().is_some() {
                    return None;
                }
                expression
            } else {
                body
            };
            return Self::simple_array_guard_method_name(&expression);
        }
        let call = node.as_call_node()?;
        let method = String::from_utf8_lossy(call.name().as_slice()).to_string();
        matches!(method.as_str(), "any?" | "all?").then_some(method)
    }

    pub(in crate::inference) fn array_guard_key_for_expression(
        node: &Node<'_>,
    ) -> Option<ArrayGuardKey> {
        if let Some(name) = Self::extract_local_var_name(node) {
            return Some(ArrayGuardKey::Local(name));
        }

        let call = node.as_call_node()?;
        if call.name().as_slice() != b"values"
            || !Self::call_has_no_arguments(&call)
            || call.block().is_some()
        {
            return None;
        }
        let receiver = call.receiver()?;
        let name = Self::extract_local_var_name(&receiver)?;
        Some(ArrayGuardKey::HashValues(name))
    }

    fn type_members_have_class_name(&self, ty: &Type, expected: &str) -> bool {
        match ty {
            Type::Union(parts) => {
                !parts.is_empty()
                    && parts
                        .iter()
                        .all(|part| self.type_members_have_class_name(part, expected))
            }
            _ => self
                .type_to_class_name(ty)
                .is_some_and(|name| Self::class_type_base_name(&name) == expected),
        }
    }

    fn array_guard_key_and_type(
        &mut self,
        class_name: &str,
        expression: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(ArrayGuardKey, Type)> {
        let key = Self::array_guard_key_for_expression(expression)?;
        let array_type = self.infer_node_type(class_name, expression, parse_result, scope);
        let array_type = self.resolve_receiver_method_refs(&array_type);
        if !Self::is_array_like_type(&array_type)
            || self.type_has_known_source_instance_method_override(&array_type, "any?", scope)
            || self.type_has_known_source_instance_method_override(&array_type, "all?", scope)
            || self.type_has_known_source_instance_method_override(&array_type, "first", scope)
        {
            return None;
        }

        if let ArrayGuardKey::HashValues(name) = &key {
            let hash_type = self.resolve_narrowing_input_type(class_name, scope, scope.get(name)?);
            if !self.type_members_have_class_name(&hash_type, "Hash")
                || self.type_has_known_source_instance_method_override(&hash_type, "values", scope)
            {
                return None;
            }
        }

        Some((key, array_type))
    }

    fn array_guard_condition(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<ArrayGuardCondition> {
        if let Some(parentheses) = node.as_parentheses_node() {
            let body = parentheses.body()?;
            let expression = if let Some(statements) = body.as_statements_node() {
                let mut nodes = statements.body().iter();
                let expression = nodes.next()?;
                if nodes.next().is_some() {
                    return None;
                }
                expression
            } else {
                body
            };
            return self.array_guard_condition(class_name, &expression, parse_result, scope);
        }
        let call = node.as_call_node()?;
        let receiver = call.receiver()?;
        let (key, array_type) =
            self.array_guard_key_and_type(class_name, &receiver, parse_result, scope)?;
        match call.name().as_slice() {
            b"any?" if Self::call_has_no_arguments(&call) && call.block().is_none() => {
                Some(ArrayGuardCondition::NonEmpty(key))
            }
            b"all?" if call.block().is_none() => {
                let mut args = call.arguments()?.arguments().iter();
                let type_node = args.next()?;
                if args.next().is_some() {
                    return None;
                }
                let target_class = match &type_node {
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                        self.resolve_type_test_target_name(&type_node, class_name)?
                    }
                    _ => return None,
                };
                self.ensure_external_class(&target_class);
                if self
                    .registry
                    .class_data_for(&target_class)
                    .is_none_or(|data| data.is_module)
                    || !self.uses_standard_class_case_equality_in_scope(&target_class, scope)
                {
                    return None;
                }
                let element_type = Self::enumerable_element_type(&array_type);
                let element_type = self
                    .narrow_type_by_kind_of(&element_type, &target_class)
                    .unwrap_or(Type::Bot);
                Some(ArrayGuardCondition::ElementsOf(key, element_type))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn array_guard_fact_from_conjunction(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(ArrayGuardKey, Type)> {
        if let Some(parentheses) = predicate.as_parentheses_node() {
            let body = parentheses.body()?;
            let expression = if let Some(statements) = body.as_statements_node() {
                let mut nodes = statements.body().iter();
                let expression = nodes.next()?;
                if nodes.next().is_some() {
                    return None;
                }
                expression
            } else {
                body
            };
            return self.array_guard_fact_from_conjunction(
                class_name,
                &expression,
                parse_result,
                scope,
            );
        }
        let conjunction = predicate.as_and_node()?;
        let left = conjunction.left();
        let right = conjunction.right();
        let left_method = Self::simple_array_guard_method_name(&left)?;
        let right_method = Self::simple_array_guard_method_name(&right)?;
        if left_method == right_method {
            return None;
        }
        let left = self.array_guard_condition(class_name, &left, parse_result, scope)?;
        let right = self.array_guard_condition(class_name, &right, parse_result, scope)?;
        match (left, right) {
            (
                ArrayGuardCondition::NonEmpty(left_key),
                ArrayGuardCondition::ElementsOf(right_key, ty),
            )
            | (
                ArrayGuardCondition::ElementsOf(right_key, ty),
                ArrayGuardCondition::NonEmpty(left_key),
            ) if left_key == right_key => Some((left_key, ty)),
            _ => None,
        }
    }

    pub(in crate::inference) fn invalidate_array_element_facts_for_statement(
        node: &Node<'_>,
        scope: &mut Scope,
    ) {
        if !scope.array_element_facts.is_empty() {
            array_element_flow::invalidate_array_element_facts(
                node,
                Arc::make_mut(&mut scope.array_element_facts),
            );
        }
    }

    pub(in crate::inference) fn statement_consumes_array_first_fact(
        node: &Node<'_>,
        facts: &HashMap<ArrayGuardKey, Type>,
    ) -> bool {
        let expression = if let Some(write) = node.as_local_variable_write_node() {
            write.value()
        } else if node.as_call_node().is_some() {
            return Self::call_consumes_array_first_fact(node, facts);
        } else {
            return false;
        };
        Self::call_consumes_array_first_fact(&expression, facts)
    }

    fn call_consumes_array_first_fact(
        expression: &Node<'_>,
        facts: &HashMap<ArrayGuardKey, Type>,
    ) -> bool {
        let Some(call) = expression.as_call_node() else {
            return false;
        };
        if call.name().as_slice() != b"first"
            || !Self::call_has_no_arguments(&call)
            || call.block().is_some()
        {
            return false;
        }
        call.receiver()
            .and_then(|receiver| Self::array_guard_key_for_expression(&receiver))
            .is_some_and(|key| facts.contains_key(&key))
    }
}
