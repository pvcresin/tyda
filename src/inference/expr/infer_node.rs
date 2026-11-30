//! The entry points that infer a node's type.

use crate::inference::*;
use std::ops::ControlFlow;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_node_type_with_scope(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Type {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Type::Untyped;
        };
        match node {
            Node::OrNode { .. } => {
                self.infer_or_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::AndNode { .. } => {
                self.infer_and_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::IfNode { .. } => {
                self.infer_if_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::UnlessNode { .. } => {
                self.infer_unless_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::CaseNode { .. } => {
                self.infer_case_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::CaseMatchNode { .. } => {
                self.infer_case_match_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::ElseNode { .. } => {
                let else_node = node.as_else_node().expect("must be ElseNode");
                if let Some(statements) = else_node.statements() {
                    self.infer_statements_return_type(class_name, &statements, parse_result, scope)
                } else {
                    Type::Nil
                }
            }
            Node::BeginNode { .. } => {
                self.infer_begin_node_with_scope(class_name, node, parse_result, scope)
            }
            Node::RescueModifierNode { .. } => {
                let rescue_node = node
                    .as_rescue_modifier_node()
                    .expect("must be RescueModifierNode");
                let expr = rescue_node.expression();
                let expr_type =
                    self.infer_last_statement_type(class_name, &expr, parse_result, scope);
                if Self::return_node_has_non_raising_arguments(&expr) {
                    expr_type
                } else {
                    scope.clear_self_facts();
                    let rescue_type = self.infer_last_statement_type(
                        class_name,
                        &rescue_node.rescue_expression(),
                        parse_result,
                        scope,
                    );
                    if Self::node_always_exits(&expr) {
                        rescue_type
                    } else {
                        expr_type.union_with(rescue_type)
                    }
                }
            }
            Node::WhileNode { .. } => {
                let while_node = node.as_while_node().expect("must be WhileNode");
                self.process_loop_scope(
                    class_name,
                    &while_node.predicate(),
                    while_node.statements(),
                    while_node.is_begin_modifier(),
                    false,
                    parse_result,
                    scope,
                )
                .0
            }
            Node::UntilNode { .. } => {
                let until_node = node.as_until_node().expect("must be UntilNode");
                self.process_loop_scope(
                    class_name,
                    &until_node.predicate(),
                    until_node.statements(),
                    until_node.is_begin_modifier(),
                    true,
                    parse_result,
                    scope,
                )
                .0
            }
            Node::ForNode { .. } => {
                let for_node = node.as_for_node().expect("must be ForNode");
                self.process_for_scope(class_name, &for_node, parse_result, scope)
            }
            _ => self.infer_node_type(class_name, node, parse_result, scope),
        }
    }

    pub(crate) fn infer_node_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        if let Some(call_node) = node.as_call_node()
            && !self.required_stdlib_features.is_empty()
        {
            let previous = self.active_source_call;
            self.active_source_call = Some(SourceCallContext {
                start_offset: call_node.location().start_offset(),
                in_method_body: scope.method_name.is_some(),
            });
            let inferred = self.infer_node_type_inner(class_name, node, parse_result, scope);
            let inferred = match std::str::from_utf8(call_node.name().as_slice()) {
                Ok(method_name) if self.stdlib_feature_extensions.contains_key(method_name) => {
                    self.drop_unloaded_stdlib_feature_refs(inferred, method_name)
                }
                _ => inferred,
            };
            self.active_source_call = previous;
            inferred
        } else {
            self.infer_node_type_inner(class_name, node, parse_result, scope)
        }
    }

    /// The type of a read on a local whose flow facts decide the result (`opts[:key]`,
    /// `list[0]`, `record.attr`).
    fn local_fact_read(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !scope.hash_key_facts.is_empty()
            && let Some(inferred) = self.hash_key_fact_read(class_name, node, parse_result, scope)
        {
            return Some(inferred);
        }
        if !scope.array_element_facts.is_empty()
            && let Some(inferred) =
                self.array_element_fact_read(class_name, node, parse_result, scope)
        {
            return Some(inferred);
        }
        if !scope.self_facts.is_empty()
            && let Some(key) = const_index_fact_key(node).or_else(|| local_reader_fact_key(node))
            && let Some(fact) = scope.self_facts.get(&key)
        {
            return Some(fact.clone());
        }
        if !scope.exclusive_receiver_facts.is_empty() {
            return Self::exclusive_receiver_attribute_read(node, scope);
        }
        None
    }

    pub(in crate::inference) fn infer_node_type_inner(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Type {
        let Some(_infer_guard) = InferNodeGuard::enter() else {
            return Type::Untyped;
        };
        if let Some((start, end, ty)) = &self.receiver_type_override
            && node.location().start_offset() == *start
            && node.location().end_offset() == *end
        {
            return ty.clone();
        }
        if let Some(inferred) = self.context_free_node_type_cached(node) {
            return self.apply_inline_assertion_for_node(node, parse_result.source(), inferred);
        }
        let span = (node.location().start_offset(), node.location().end_offset());
        if self.local_fact_dispatch_span != Some(span)
            && let Some(inferred) = self.local_fact_read(class_name, node, parse_result, scope)
        {
            // The call is still dispatched once so hover and coverage observe it as before;
            // only its result is replaced by the fact.
            let outer = self.local_fact_dispatch_span.replace(span);
            self.infer_node_type_inner(class_name, node, parse_result, scope);
            self.local_fact_dispatch_span = outer;
            return self.apply_inline_assertion_for_node(node, parse_result.source(), inferred);
        }
        if let Some(call_node) = node.as_call_node()
            && Self::is_rspec_dsl_call(&call_node, scope)
        {
            return Type::Nil;
        }

        let inferred = match node {
            Node::IntegerNode { .. } => {
                let n = node.as_integer_node().expect("must be IntegerNode");
                let integer = n.value();
                let (negative, digits) = integer.to_u32_digits();
                let ty = Self::literal_integer_type_from_digits(negative, digits);
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || ty.to_string(),
                    ty.clone(),
                );
                ty
            }
            Node::FloatNode { .. } => {
                let n = node.as_float_node().expect("must be FloatNode");
                let v = n.value();
                let s = if v.fract() == 0.0 && !v.is_infinite() && !v.is_nan() {
                    format!("{:.1}", v)
                } else {
                    format!("{}", v)
                };
                let ty = Type::LiteralFloat(s.clone());
                self.push_value_hover_snapshot(class_name, scope, node, || s, ty.clone());
                ty
            }
            Node::StringNode { .. } => {
                let n = node.as_string_node().expect("must be StringNode");
                let s = std::string::String::from_utf8_lossy(n.unescaped()).to_string();
                let ty = Type::LiteralString(s.clone());
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || ty.to_string(),
                    ty.clone(),
                );
                ty
            }
            Node::InterpolatedStringNode { .. } => {
                let interpolated = node
                    .as_interpolated_string_node()
                    .expect("must be InterpolatedStringNode");
                if Self::is_heredoc_interpolated_string(&interpolated) {
                    for part in interpolated.parts().iter() {
                        self.infer_interpolated_part(class_name, &part, parse_result, scope);
                    }
                    Type::String
                } else {
                    self.infer_interpolated_string_type(
                        class_name,
                        interpolated.parts(),
                        parse_result,
                        scope,
                    )
                }
            }
            Node::XStringNode { .. } => Type::String,
            Node::InterpolatedXStringNode { .. } => {
                let interpolated = node
                    .as_interpolated_x_string_node()
                    .expect("must be InterpolatedXStringNode");
                for part in interpolated.parts().iter() {
                    self.infer_interpolated_part(class_name, &part, parse_result, scope);
                }
                Type::String
            }
            Node::SymbolNode { .. } => {
                let n = node.as_symbol_node().expect("must be SymbolNode");
                let s = std::string::String::from_utf8_lossy(n.unescaped()).to_string();
                let ty = Type::LiteralSymbol(Sym::new(&s));
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || ty.to_string(),
                    ty.clone(),
                );
                ty
            }
            Node::InterpolatedSymbolNode { .. } => {
                let interpolated = node
                    .as_interpolated_symbol_node()
                    .expect("must be InterpolatedSymbolNode");
                self.infer_interpolated_symbol_type(
                    class_name,
                    interpolated.parts(),
                    parse_result,
                    scope,
                )
            }
            Node::TrueNode { .. } => {
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || "true".to_string(),
                    Type::True,
                );
                Type::True
            }
            Node::FalseNode { .. } => {
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || "false".to_string(),
                    Type::False,
                );
                Type::False
            }
            Node::NilNode { .. } => {
                self.push_value_hover_snapshot(
                    class_name,
                    scope,
                    node,
                    || "nil".to_string(),
                    Type::Nil,
                );
                Type::Nil
            }
            Node::RegularExpressionNode { .. } | Node::InterpolatedRegularExpressionNode { .. } => {
                Type::Class(Sym::new("Regexp"))
            }
            Node::RangeNode { .. } => self.infer_range_type(class_name, node, parse_result, scope),
            Node::RationalNode { .. } => Type::Class(Sym::new("Rational")),
            Node::ImaginaryNode { .. } => Type::Class(Sym::new("Complex")),
            Node::SourceEncodingNode { .. } => Type::Class(Sym::new("Encoding")),
            Node::SourceFileNode { .. } => Type::String,
            Node::SourceLineNode { .. } => Type::Integer,
            Node::DefinedNode { .. } => Type::String.union_with(Type::Nil),
            Node::BackReferenceReadNode { .. } => {
                let loc = node.location();
                let name = String::from_utf8_lossy(
                    &parse_result.source()[loc.start_offset()..loc.end_offset()],
                )
                .into_owned();
                self.current_global_variable_type(&name)
                    .unwrap_or_else(Self::nilable_string_type)
            }
            Node::NumberedReferenceReadNode { .. } => {
                let number = node
                    .as_numbered_reference_read_node()
                    .map_or(0, |reference| reference.number());
                let offset = node.location().start_offset();
                let block_captures = self
                    .regexp_block_captures
                    .iter()
                    .filter(|(start, end, _)| *start <= offset && offset < *end)
                    .min_by_key(|(start, end, _)| end - start)
                    .map(|(_, _, mask)| *mask);
                let (matched, required) = match block_captures {
                    Some(Some(mask)) => (true, mask),
                    Some(None) => (false, 0),
                    None => (scope.regexp_match_captures, scope.regexp_required_captures),
                };
                if matched && (1..=64).contains(&number) && required & (1 << (number - 1)) != 0 {
                    Type::String
                } else if matched {
                    Self::nilable_string_type()
                } else {
                    Type::Untyped
                }
            }
            Node::MatchLastLineNode { .. } => Self::nilable_integer_type(),
            Node::InterpolatedMatchLastLineNode { .. } => {
                let match_node = node
                    .as_interpolated_match_last_line_node()
                    .expect("must be InterpolatedMatchLastLineNode");
                for part in match_node.parts().iter() {
                    self.infer_interpolated_part(class_name, &part, parse_result, scope);
                }
                Self::nilable_integer_type()
            }
            Node::SelfNode { .. } => {
                let ty = scope.current_self_type(class_name);
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: "self".to_string(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                ty
            }

            Node::ArrayNode { .. } => self.infer_array_type(class_name, node, parse_result, scope),
            Node::HashNode { .. } => self.infer_hash_type(class_name, node, parse_result, scope),
            Node::ImplicitNode { .. } => {
                if self.supports_hash_value_omission() {
                    let implicit = node.as_implicit_node().expect("must be ImplicitNode");
                    self.infer_node_type(class_name, &implicit.value(), parse_result, scope)
                } else {
                    Type::Untyped
                }
            }
            Node::MatchPredicateNode { .. } => {
                if self.supports_pattern_matching() {
                    let match_node = node
                        .as_match_predicate_node()
                        .expect("must be MatchPredicateNode");
                    self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
                    Type::Bool
                } else {
                    Type::Untyped
                }
            }
            Node::MatchRequiredNode { .. } => {
                if self.supports_pattern_matching() {
                    let match_node = node
                        .as_match_required_node()
                        .expect("must be MatchRequiredNode");
                    self.infer_node_type(class_name, &match_node.value(), parse_result, scope);
                    Type::Nil
                } else {
                    Type::Untyped
                }
            }
            Node::MatchWriteNode { .. } => {
                let match_node = node.as_match_write_node().expect("must be MatchWriteNode");
                self.infer_node_type(
                    class_name,
                    &match_node.call().as_node(),
                    parse_result,
                    scope,
                );
                Self::nilable_integer_type()
            }
            Node::FlipFlopNode { .. } => {
                let flip = node.as_flip_flop_node().expect("must be FlipFlopNode");
                if let Some(left) = flip.left() {
                    self.infer_node_type(class_name, &left, parse_result, scope);
                }
                if let Some(right) = flip.right() {
                    self.infer_node_type(class_name, &right, parse_result, scope);
                }
                Type::Bool
            }

            Node::LocalVariableReadNode { .. } => {
                let read_node = node
                    .as_local_variable_read_node()
                    .expect("must be LocalVariableReadNode");
                let var_name = String::from_utf8_lossy(read_node.name().as_slice()).to_string();
                let ty = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: var_name.clone(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                if let Some(loc) = scope.definition_location(&var_name) {
                    self.push_source_definition_snapshot(
                        node.location().start_offset(),
                        node.location().end_offset(),
                        loc,
                    );
                }
                ty
            }

            Node::ItLocalVariableReadNode { .. } => {
                let ty = if self.supports_it_parameter() {
                    scope.get("it").cloned().unwrap_or(Type::Untyped)
                } else {
                    Type::Untyped
                };
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: "it".to_string(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                if let Some(loc) = scope.definition_location("it") {
                    self.push_source_definition_snapshot(
                        node.location().start_offset(),
                        node.location().end_offset(),
                        loc,
                    );
                }
                ty
            }

            Node::LocalVariableWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                self.push_variable_write_hover(class_name, scope, node, &var_name, &value_type);
                value_type
            }

            Node::InstanceVariableReadNode { .. } => {
                let read_node = node
                    .as_instance_variable_read_node()
                    .expect("must be InstanceVariableReadNode");
                let ivar_name = String::from_utf8_lossy(read_node.name().as_slice()).to_string();
                let settled_ivar = self
                    .read_settled_ivars
                    .then(|| self.registry.lookup_ivar_type(class_name, &ivar_name))
                    .flatten()
                    .filter(|ty| !scope.singleton_dispatch && Self::is_concrete(ty))
                    .map(Type::widen_tuple_to_array);
                let result = if let Some(fact) = scope.self_facts.get(&ivar_name) {
                    fact.clone()
                } else if let Some(settled_ivar) = settled_ivar {
                    settled_ivar
                } else if scope.singleton_dispatch {
                    self.singleton_ivars
                        .get(&(class_name.to_string(), ivar_name.clone()))
                        .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
                        .or_else(|| {
                            self.registry
                                .lookup_singleton_ivar_type(class_name, &ivar_name)
                        })
                        .unwrap_or_else(|| Type::IvarRef(Sym::new(&ivar_name)))
                } else {
                    Type::IvarRef(Sym::new(&ivar_name))
                };
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: ivar_name.clone(),
                    target: HoverTarget::Value(result.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                result
            }

            Node::InstanceVariableWriteNode { .. } => {
                let write_node = node
                    .as_instance_variable_write_node()
                    .expect("must be InstanceVariableWriteNode");
                let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                self.push_variable_write_hover(class_name, scope, node, &ivar_name, &value_type);
                value_type
            }

            Node::LocalVariableOrWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_or_write_node()
                    .expect("must be LocalVariableOrWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let existing = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
                let result = Self::infer_or_write_result(&existing, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
                result
            }

            Node::LocalVariableAndWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_and_write_node()
                    .expect("must be LocalVariableAndWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let current_type = scope.get(&var_name).cloned().unwrap_or(Type::Nil);
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let result = Self::infer_and_write_result(&current_type, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
                result
            }

            Node::LocalVariableOperatorWriteNode { .. } => {
                let write_node = node
                    .as_local_variable_operator_write_node()
                    .expect("must be LocalVariableOperatorWriteNode");
                let var_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let current_type = scope.get(&var_name).cloned().unwrap_or(Type::Untyped);
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                let result =
                    self.infer_operator_write_result(&current_type, &operator_name, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &var_name, &result);
                result
            }
            Node::InstanceVariableOperatorWriteNode { .. } => {
                let write_node = node
                    .as_instance_variable_operator_write_node()
                    .expect("must be InstanceVariableOperatorWriteNode");
                let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let current_type = self
                    .current_ivar_type(class_name, scope, &ivar_name)
                    .unwrap_or(Type::Untyped);
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                let result =
                    self.infer_operator_write_result(&current_type, &operator_name, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &ivar_name, &result);
                result
            }
            Node::ConstantOperatorWriteNode { .. } => {
                let write_node = node
                    .as_constant_operator_write_node()
                    .expect("must be ConstantOperatorWriteNode");
                let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                let result = self.infer_constant_name_write_result(
                    class_name,
                    &const_name,
                    &write_node.value(),
                    "operator",
                    Some(&operator_name),
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                );
                let start = node.location().start_offset();
                let end = start + const_name.len();
                self.push_hover_snapshot(HoverSnapshot {
                    start,
                    end,
                    name: const_name,
                    target: HoverTarget::Value(result.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                result
            }

            Node::InstanceVariableOrWriteNode { .. } => {
                let write_node = node
                    .as_instance_variable_or_write_node()
                    .expect("must be InstanceVariableOrWriteNode");
                let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let resolved = self
                    .current_ivar_type(class_name, scope, &ivar_name)
                    .unwrap_or(Type::Nil);
                let resolved = Self::infer_or_write_result(&resolved, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &ivar_name, &resolved);
                resolved
            }

            Node::InstanceVariableAndWriteNode { .. } => {
                let write_node = node
                    .as_instance_variable_and_write_node()
                    .expect("must be InstanceVariableAndWriteNode");
                let ivar_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let resolved = self
                    .current_ivar_type(class_name, scope, &ivar_name)
                    .unwrap_or(Type::Nil);
                let resolved = Self::infer_and_write_result(&resolved, &value_type);
                self.push_variable_write_hover(class_name, scope, node, &ivar_name, &resolved);
                resolved
            }

            Node::CallOrWriteNode { .. } => {
                let write_node = node
                    .as_call_or_write_node()
                    .expect("must be CallOrWriteNode");
                let read_name =
                    String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
                self.infer_call_write_result(
                    class_name,
                    write_node.receiver(),
                    &read_name,
                    &write_node.value(),
                    "or",
                    None,
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }
            Node::CallAndWriteNode { .. } => {
                let write_node = node
                    .as_call_and_write_node()
                    .expect("must be CallAndWriteNode");
                let read_name =
                    String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
                self.infer_call_write_result(
                    class_name,
                    write_node.receiver(),
                    &read_name,
                    &write_node.value(),
                    "and",
                    None,
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }
            Node::CallOperatorWriteNode { .. } => {
                let write_node = node
                    .as_call_operator_write_node()
                    .expect("must be CallOperatorWriteNode");
                let read_name =
                    String::from_utf8_lossy(write_node.read_name().as_slice()).to_string();
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                self.infer_call_write_result(
                    class_name,
                    write_node.receiver(),
                    &read_name,
                    &write_node.value(),
                    "operator",
                    Some(&operator_name),
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }
            Node::IndexOrWriteNode { .. } => {
                let write_node = node
                    .as_index_or_write_node()
                    .expect("must be IndexOrWriteNode");
                self.infer_index_write_result(
                    class_name,
                    write_node.receiver(),
                    write_node.arguments(),
                    &write_node.value(),
                    "or",
                    None,
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }
            Node::IndexAndWriteNode { .. } => {
                let write_node = node
                    .as_index_and_write_node()
                    .expect("must be IndexAndWriteNode");
                self.infer_index_write_result(
                    class_name,
                    write_node.receiver(),
                    write_node.arguments(),
                    &write_node.value(),
                    "and",
                    None,
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }
            Node::IndexOperatorWriteNode { .. } => {
                let write_node = node
                    .as_index_operator_write_node()
                    .expect("must be IndexOperatorWriteNode");
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                self.infer_index_write_result(
                    class_name,
                    write_node.receiver(),
                    write_node.arguments(),
                    &write_node.value(),
                    "operator",
                    Some(&operator_name),
                    write_node.is_safe_navigation(),
                    parse_result,
                    scope,
                )
            }

            Node::CallNode { .. } => {
                match self.infer_call_node(class_name, node, parse_result, scope) {
                    ControlFlow::Continue(inferred) => inferred,
                    ControlFlow::Break(early) => return early,
                }
            }

            Node::IfNode { .. } => self.infer_if_node(class_name, node, parse_result, scope),

            Node::UnlessNode { .. } => {
                self.infer_unless_node(class_name, node, parse_result, scope)
            }

            Node::CaseNode { .. } => self.infer_case_node(class_name, node, parse_result, scope),
            Node::CaseMatchNode { .. } => {
                self.infer_case_match_node(class_name, node, parse_result, scope)
            }

            Node::ElseNode { .. } => {
                let else_node = node.as_else_node().expect("must be ElseNode");
                if let Some(statements) = else_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut scope.fork_for_branch(),
                    )
                } else {
                    Type::Nil
                }
            }

            Node::AndNode { .. } => {
                let and_node = node.as_and_node().expect("must be AndNode");
                let left_type =
                    self.infer_node_type(class_name, &and_node.left(), parse_result, scope);
                let mut right_scope = scope.fork_for_branch();
                self.apply_compound_branch_leaf(
                    class_name,
                    &and_node.left(),
                    parse_result,
                    scope,
                    &mut right_scope,
                    true,
                );
                self.apply_condition_effects(
                    class_name,
                    &and_node.left(),
                    ConditionOutcome::Truthy,
                    parse_result,
                    &mut right_scope,
                );
                if let Some((name, methods)) = self.extract_positive_respond_to_guard(
                    class_name,
                    &and_node.left(),
                    parse_result,
                    scope,
                ) {
                    right_scope.add_respond_to_guard(&name, methods);
                }
                let right_type =
                    self.infer_node_type(class_name, &and_node.right(), parse_result, &right_scope);
                let mut result_types = Vec::new();
                if let Some(falsy) = Self::deferred_falsy_only(&left_type) {
                    result_types.push(falsy);
                }
                result_types.push(right_type);
                Type::from_type_vec_preserve_untyped(result_types)
            }

            Node::OrNode { .. } => {
                let or_node = node.as_or_node().expect("must be OrNode");
                let left_type =
                    self.infer_node_type(class_name, &or_node.left(), parse_result, scope);
                let mut right_scope = scope.fork_for_branch();
                self.apply_compound_branch_leaf(
                    class_name,
                    &or_node.left(),
                    parse_result,
                    scope,
                    &mut right_scope,
                    false,
                );
                self.apply_condition_effects(
                    class_name,
                    &or_node.left(),
                    ConditionOutcome::Falsy,
                    parse_result,
                    &mut right_scope,
                );
                let right_type =
                    self.infer_node_type(class_name, &or_node.right(), parse_result, &right_scope);
                let right_type =
                    Self::optional_block_value_type(&or_node.right(), right_type, scope);
                let mut result_types = Vec::new();
                if let Some(truthy) = Self::deferred_truthy_only(&left_type) {
                    result_types.push(truthy);
                }
                result_types.push(right_type);
                let preserve_empty_array_shape = result_types.len() == 2
                    && matches!(&result_types[1], Type::Tuple(elements) if elements.is_empty())
                    && Self::is_tuple_shape_union(&result_types[0]);
                if preserve_empty_array_shape {
                    Type::from_type_vec_preserve_short_circuit_array_shape(result_types)
                } else {
                    Type::from_type_vec_preserve_untyped(result_types)
                }
            }

            Node::ParenthesesNode { .. } => {
                let paren = node.as_parentheses_node().expect("must be ParenthesesNode");
                if let Some(body) = paren.body() {
                    self.infer_body_return_type(
                        class_name,
                        &body,
                        parse_result,
                        &mut scope.fork_for_branch(),
                    )
                } else {
                    Type::Nil
                }
            }

            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                self.infer_statements_return_type(
                    class_name,
                    &statements,
                    parse_result,
                    &mut scope.clone(),
                )
            }

            Node::ReturnNode { .. } => {
                let return_node = node.as_return_node().expect("must be ReturnNode");
                self.infer_control_arguments_type(
                    class_name,
                    return_node.arguments(),
                    parse_result,
                    scope,
                )
            }

            Node::ConstantReadNode { .. } => {
                let const_node = node
                    .as_constant_read_node()
                    .expect("must be ConstantReadNode");
                let name = String::from_utf8_lossy(const_node.name().as_slice()).to_string();
                let ty = self.resolve_constant_type_in_scope(&name, class_name);
                if ty == Type::Untyped || self.pending_constant_names.contains(&name) {
                    self.unresolved_constant_reads += 1;
                }
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: name.clone(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                self.push_constant_definition_snapshot(
                    node.location().start_offset(),
                    node.location().end_offset(),
                    &name,
                    class_name,
                    &ty,
                );
                ty
            }

            Node::ConstantWriteNode { .. } => {
                let write_node = node
                    .as_constant_write_node()
                    .expect("must be ConstantWriteNode");
                let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                let value_type =
                    self.infer_node_type(class_name, &write_node.value(), parse_result, scope);
                let alias = self.constant_write_alias(
                    class_name,
                    &write_node.value(),
                    &value_type,
                    parse_result,
                );
                self.set_constant_value(
                    class_name,
                    &const_name,
                    value_type.clone(),
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    alias,
                );
                self.push_hover_snapshot(HoverSnapshot {
                    start: write_node.location().start_offset(),
                    end: write_node.location().start_offset() + write_node.name().as_slice().len(),
                    name: String::from_utf8_lossy(write_node.name().as_slice()).to_string(),
                    target: HoverTarget::Value(value_type.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                self.push_source_definition_snapshot(
                    write_node.location().start_offset(),
                    write_node.location().start_offset() + write_node.name().as_slice().len(),
                    offset_to_location(parse_result.source(), write_node.location().start_offset()),
                );
                value_type
            }
            Node::ConstantOrWriteNode { .. } => {
                let write_node = node
                    .as_constant_or_write_node()
                    .expect("must be ConstantOrWriteNode");
                let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                self.infer_constant_name_write_result(
                    class_name,
                    &const_name,
                    &write_node.value(),
                    "or",
                    None,
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }
            Node::ConstantAndWriteNode { .. } => {
                let write_node = node
                    .as_constant_and_write_node()
                    .expect("must be ConstantAndWriteNode");
                let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
                self.infer_constant_name_write_result(
                    class_name,
                    &const_name,
                    &write_node.value(),
                    "and",
                    None,
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }
            Node::ConstantPathWriteNode { .. } => {
                let write_node = node
                    .as_constant_path_write_node()
                    .expect("must be ConstantPathWriteNode");
                let target = write_node.target().as_node();
                let path = self
                    .resolve_self_class_const_path(&target, class_name, scope)
                    .unwrap_or_else(|| self.resolve_constant_path(&target, parse_result));
                self.infer_constant_path_write_result(
                    class_name,
                    &path,
                    &write_node.value(),
                    "assign",
                    None,
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }
            Node::ConstantPathOrWriteNode { .. } => {
                let write_node = node
                    .as_constant_path_or_write_node()
                    .expect("must be ConstantPathOrWriteNode");
                let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
                self.infer_constant_path_write_result(
                    class_name,
                    &path,
                    &write_node.value(),
                    "or",
                    None,
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }
            Node::ConstantPathAndWriteNode { .. } => {
                let write_node = node
                    .as_constant_path_and_write_node()
                    .expect("must be ConstantPathAndWriteNode");
                let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
                self.infer_constant_path_write_result(
                    class_name,
                    &path,
                    &write_node.value(),
                    "and",
                    None,
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }
            Node::ConstantPathOperatorWriteNode { .. } => {
                let write_node = node
                    .as_constant_path_operator_write_node()
                    .expect("must be ConstantPathOperatorWriteNode");
                let path = self.resolve_constant_path(&write_node.target().as_node(), parse_result);
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write_node.binary_operator_loc().start_offset(),
                    write_node.binary_operator_loc().end_offset(),
                );
                self.infer_constant_path_write_result(
                    class_name,
                    &path,
                    &write_node.value(),
                    "operator",
                    Some(&operator_name),
                    Some(offset_to_location(
                        parse_result.source(),
                        write_node.location().start_offset(),
                    )),
                    parse_result,
                    scope,
                )
            }

            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                if Self::begin_ensure_always_exits(&begin_node) {
                    return Type::Bot;
                }
                if let Some(ref rescue_clause) =
                    self.live_rescue_clause(class_name, &begin_node, parse_result, scope)
                {
                    let normal_type = if let Some(else_clause) = begin_node.else_clause()
                        && let Some(stmts) = else_clause.statements()
                    {
                        self.infer_statements_return_type(
                            class_name,
                            &stmts,
                            parse_result,
                            &mut scope.clone(),
                        )
                    } else if let Some(stmts) = begin_node.statements() {
                        self.infer_statements_return_type(
                            class_name,
                            &stmts,
                            parse_result,
                            &mut scope.clone(),
                        )
                    } else {
                        Type::Nil
                    };
                    let rescue_type = self.infer_rescue_type(
                        class_name,
                        rescue_clause,
                        parse_result,
                        &mut scope.clone(),
                    );
                    normal_type.union_with(rescue_type)
                } else if let Some(stmts) = begin_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &stmts,
                        parse_result,
                        &mut scope.clone(),
                    )
                } else {
                    Type::Nil
                }
            }

            Node::RescueModifierNode { .. } => {
                let rescue_node = node
                    .as_rescue_modifier_node()
                    .expect("must be RescueModifierNode");
                let expr = rescue_node.expression();
                if Self::return_node_has_non_raising_arguments(&expr) {
                    return self.infer_node_type(class_name, &expr, parse_result, scope);
                }
                let rescue_expr = rescue_node.rescue_expression();
                let rescue_type =
                    self.infer_node_type(class_name, &rescue_expr, parse_result, scope);
                if Self::node_always_exits(&expr) {
                    rescue_type
                } else {
                    self.infer_node_type(class_name, &expr, parse_result, scope)
                        .union_with(rescue_type)
                }
            }

            Node::WhileNode { .. } => {
                let while_node = node.as_while_node().expect("must be WhileNode");
                self.infer_loop_type(
                    class_name,
                    &while_node.predicate(),
                    while_node.statements(),
                    while_node.is_begin_modifier(),
                    false,
                    parse_result,
                    scope,
                )
            }
            Node::UntilNode { .. } => {
                let until_node = node.as_until_node().expect("must be UntilNode");
                self.infer_loop_type(
                    class_name,
                    &until_node.predicate(),
                    until_node.statements(),
                    until_node.is_begin_modifier(),
                    true,
                    parse_result,
                    scope,
                )
            }
            Node::ForNode { .. } => {
                let for_node = node.as_for_node().expect("must be ForNode");
                self.infer_for_type(class_name, &for_node, parse_result, scope)
            }

            Node::MultiWriteNode { .. } => {
                let mut scope_clone = scope.clone();
                self.process_multi_write(class_name, node, parse_result, &mut scope_clone)
            }

            Node::SplatNode { .. } => {
                let splat = node.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    let inner = self.infer_node_type(class_name, &expr, parse_result, scope);
                    match inner {
                        Type::Array(_) => inner,
                        _ => Type::Array(Some(Box::new(inner))),
                    }
                } else {
                    Type::Untyped
                }
            }

            Node::ForwardingSuperNode { .. } => {
                let block_node = node
                    .as_forwarding_super_node()
                    .and_then(|forwarding_super| forwarding_super.block());
                if let Some(body) = self.active_method_body.as_mut() {
                    body.has_super_call = true;
                }
                let call_has_block = block_node.is_some();
                let block = self.register_forwarding_super_call_site(
                    class_name,
                    scope,
                    block_node,
                    parse_result,
                );
                let ty = self
                    .resolve_super_call_return(
                        class_name,
                        scope,
                        None,
                        None,
                        block.as_ref(),
                        call_has_block,
                    )
                    .unwrap_or(Type::Untyped);
                self.push_super_hover_snapshot(class_name, node, scope, &ty);
                ty
            }
            Node::SuperNode { .. } => {
                let super_node = node.as_super_node().expect("must be SuperNode");
                if let Some(body) = self.active_method_body.as_mut() {
                    body.has_super_call = true;
                }
                let explicit_empty = super_node.arguments().is_none()
                    && Self::source_slice_contains_explicit_empty_super(
                        parse_result.source(),
                        super_node.location().start_offset(),
                        super_node.location().end_offset(),
                    );
                let block = if explicit_empty {
                    // `super()` is an explicit zero-argument call; it must not
                    // forward the child method's arguments to the parent.
                    if super_node.block().is_some() {
                        self.register_super_call_site(class_name, node, parse_result, scope)
                    } else {
                        None
                    }
                } else if super_node.arguments().is_none() {
                    self.register_forwarding_super_call_site(
                        class_name,
                        scope,
                        super_node.block().and_then(|block| block.as_block_node()),
                        parse_result,
                    )
                } else {
                    self.register_super_call_site(class_name, node, parse_result, scope)
                };
                let ty = self
                    .resolve_super_call_return(
                        class_name,
                        scope,
                        Some(node),
                        Some(parse_result),
                        block.as_ref(),
                        super_node.block().is_some(),
                    )
                    .unwrap_or(Type::Untyped);
                self.push_super_hover_snapshot(class_name, node, scope, &ty);
                ty
            }
            Node::ForwardingArgumentsNode { .. } => Type::Untyped,

            Node::LambdaNode { .. } => {
                self.infer_lambda_type(class_name, node, parse_result, scope)
            }

            Node::YieldNode { .. } => {
                let yield_node = node.as_yield_node().expect("must be YieldNode");
                let mut arg_types = Vec::new();
                if let Some(args) = yield_node.arguments() {
                    for arg in args.arguments().iter() {
                        arg_types.push(self.infer_node_type(class_name, &arg, parse_result, scope));
                    }
                }
                Type::BlockReturnRef
            }

            Node::ShareableConstantNode { .. } => {
                let shareable = node
                    .as_shareable_constant_node()
                    .expect("must be ShareableConstantNode");
                self.infer_node_type(class_name, &shareable.write(), parse_result, scope)
            }

            Node::PreExecutionNode { .. } => {
                let pre_node = node
                    .as_pre_execution_node()
                    .expect("must be PreExecutionNode");
                if let Some(statements) = pre_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut scope.clone(),
                    )
                } else {
                    Type::Nil
                }
            }

            Node::PostExecutionNode { .. } => {
                let post_node = node
                    .as_post_execution_node()
                    .expect("must be PostExecutionNode");
                if let Some(statements) = post_node.statements() {
                    self.infer_statements_return_type(
                        class_name,
                        &statements,
                        parse_result,
                        &mut scope.clone(),
                    )
                } else {
                    Type::Nil
                }
            }

            Node::RedoNode { .. } | Node::RetryNode { .. } => Type::Bot,

            Node::ModuleNode { .. }
            | Node::RescueNode { .. }
            | Node::EnsureNode { .. }
            | Node::BlockNode { .. }
            | Node::ErrorRecoveryNode { .. } => Type::Untyped,

            Node::ClassVariableReadNode { .. } => {
                let read = node
                    .as_class_variable_read_node()
                    .expect("must be ClassVariableReadNode");
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let ty = self
                    .current_class_variable_type(class_name, &name)
                    .unwrap_or(Type::Untyped);
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: name.clone(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                ty
            }

            Node::ClassVariableWriteNode { .. } => {
                let write = node
                    .as_class_variable_write_node()
                    .expect("must be ClassVariableWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let value_ty =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                self.record_class_variable(class_name, &name, value_ty.clone());
                self.push_variable_write_hover(class_name, scope, node, &name, &value_ty);
                value_ty
            }

            Node::ClassVariableOrWriteNode { .. } => {
                let write = node
                    .as_class_variable_or_write_node()
                    .expect("must be ClassVariableOrWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let value_ty =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                self.record_class_variable(class_name, &name, value_ty.clone());
                let existing = self
                    .current_class_variable_type(class_name, &name)
                    .unwrap_or(Type::Nil);
                let result = Self::infer_or_write_result(&existing, &value_ty);
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::ClassVariableAndWriteNode { .. } => {
                let write = node
                    .as_class_variable_and_write_node()
                    .expect("must be ClassVariableAndWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let value_ty =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                self.record_class_variable(class_name, &name, value_ty.clone());
                let existing = self
                    .current_class_variable_type(class_name, &name)
                    .unwrap_or(Type::Nil);
                let result = Self::infer_and_write_result(&existing, &value_ty);
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::ClassVariableOperatorWriteNode { .. } => {
                let write = node
                    .as_class_variable_operator_write_node()
                    .expect("must be ClassVariableOperatorWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let value_ty =
                    self.infer_node_type(class_name, &write.value(), parse_result, scope);
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write.binary_operator_loc().start_offset(),
                    write.binary_operator_loc().end_offset(),
                );
                let current_ty = self
                    .current_class_variable_type(class_name, &name)
                    .unwrap_or(Type::Untyped);
                let result_ty =
                    self.infer_operator_write_result(&current_ty, &operator_name, &value_ty);
                self.record_class_variable(class_name, &name, result_ty.clone());
                self.push_variable_write_hover(class_name, scope, node, &name, &result_ty);
                result_ty
            }

            Node::GlobalVariableWriteNode { .. } => {
                let write = node
                    .as_global_variable_write_node()
                    .expect("must be GlobalVariableWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let result = self.infer_global_write_result(
                    class_name,
                    &name,
                    &write.value(),
                    "assign",
                    None,
                    parse_result,
                    scope,
                );
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::GlobalVariableOrWriteNode { .. } => {
                let write = node
                    .as_global_variable_or_write_node()
                    .expect("must be GlobalVariableOrWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let result = self.infer_global_write_result(
                    class_name,
                    &name,
                    &write.value(),
                    "or",
                    None,
                    parse_result,
                    scope,
                );
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::GlobalVariableAndWriteNode { .. } => {
                let write = node
                    .as_global_variable_and_write_node()
                    .expect("must be GlobalVariableAndWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let result = self.infer_global_write_result(
                    class_name,
                    &name,
                    &write.value(),
                    "and",
                    None,
                    parse_result,
                    scope,
                );
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::GlobalVariableOperatorWriteNode { .. } => {
                let write = node
                    .as_global_variable_operator_write_node()
                    .expect("must be GlobalVariableOperatorWriteNode");
                let name = String::from_utf8_lossy(write.name().as_slice()).to_string();
                let operator_name = self.operator_name_from_range(
                    parse_result,
                    write.binary_operator_loc().start_offset(),
                    write.binary_operator_loc().end_offset(),
                );
                let result = self.infer_global_write_result(
                    class_name,
                    &name,
                    &write.value(),
                    "operator",
                    Some(&operator_name),
                    parse_result,
                    scope,
                );
                self.push_variable_write_hover(class_name, scope, node, &name, &result);
                result
            }

            Node::BreakNode { .. } => {
                let break_node = node.as_break_node().expect("must be BreakNode");
                self.infer_control_arguments_type(
                    class_name,
                    break_node.arguments(),
                    parse_result,
                    scope,
                )
            }

            Node::NextNode { .. } => {
                let next_node = node.as_next_node().expect("must be NextNode");
                self.infer_control_arguments_type(
                    class_name,
                    next_node.arguments(),
                    parse_result,
                    scope,
                )
            }

            Node::GlobalVariableReadNode { .. } => {
                let read = node
                    .as_global_variable_read_node()
                    .expect("must be GlobalVariableReadNode");
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let ty = self.current_global_variable_type(&name).unwrap_or_else(|| {
                    match name.as_str() {
                        "$0" | "$PROGRAM_NAME" => Type::String,
                        // A read that has neither a method-local flow value nor a registry program-wide value yet becomes a deferred ref, and picks up a write from elsewhere via the later global resolution (an order-independent cross-method read).
                        _ => Type::GlobalVariableRef(Sym::new(&name)),
                    }
                });
                self.push_hover_snapshot(HoverSnapshot {
                    start: node.location().start_offset(),
                    end: node.location().end_offset(),
                    name: name.clone(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_name.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
                ty
            }

            Node::ConstantPathNode { .. } => {
                // `self.class::CONST` has an unresolvable raw path ("Unknown"), but inside an instance method `self.class` is effectively the current class — so rewrite the path to `<class_name>::CONST`.
                let path = self
                    .resolve_self_class_const_path(node, class_name, scope)
                    .unwrap_or_else(|| self.resolve_constant_path(node, parse_result));
                let ty = self.resolve_constant_type_in_scope(&path, class_name);
                self.push_constant_path_hover_snapshots(
                    node,
                    &path,
                    class_name,
                    &ty,
                    parse_result,
                    scope,
                );
                self.push_constant_path_definition_snapshots(
                    node,
                    &path,
                    class_name,
                    &ty,
                    parse_result,
                );
                ty
            }

            _ => Type::Untyped,
        };
        self.apply_inline_assertion_for_node(node, parse_result.source(), inferred)
    }
}
