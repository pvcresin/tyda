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
        if !self.argument_watch_frames.is_empty() {
            self.mark_argument_inferred(node, parse_result);
        }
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
        if !self.argument_watch_frames.is_empty() {
            self.mark_argument_inferred(node, parse_result);
        }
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
            Node::IntegerNode { .. } => self.infer_integer_node(class_name, node, scope),
            Node::FloatNode { .. } => self.infer_float_node(class_name, node, scope),
            Node::StringNode { .. } => self.infer_string_node(class_name, node, scope),
            Node::InterpolatedStringNode { .. } => {
                self.infer_interpolated_string_node(class_name, node, parse_result, scope)
            }
            Node::XStringNode { .. } => Type::String,
            Node::InterpolatedXStringNode { .. } => {
                self.infer_interpolated_x_string_node(class_name, node, parse_result, scope)
            }
            Node::SymbolNode { .. } => self.infer_symbol_node(class_name, node, scope),
            Node::InterpolatedSymbolNode { .. } => {
                self.infer_interpolated_symbol_node(class_name, node, parse_result, scope)
            }
            Node::TrueNode { .. } => self.infer_true_node(class_name, node, scope),
            Node::FalseNode { .. } => self.infer_false_node(class_name, node, scope),
            Node::NilNode { .. } => self.infer_nil_node(class_name, node, scope),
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
                self.infer_back_reference_read_node(node, parse_result)
            }
            Node::NumberedReferenceReadNode { .. } => {
                self.infer_numbered_reference_read_node(node, scope)
            }
            Node::MatchLastLineNode { .. } => Self::nilable_integer_type(),
            Node::InterpolatedMatchLastLineNode { .. } => {
                self.infer_interpolated_match_last_line_node(class_name, node, parse_result, scope)
            }
            Node::SelfNode { .. } => self.infer_self_node(class_name, node, scope),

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
                self.infer_match_predicate_node(class_name, node, parse_result, scope)
            }
            Node::MatchRequiredNode { .. } => {
                self.infer_match_required_node(class_name, node, parse_result, scope)
            }
            Node::MatchWriteNode { .. } => {
                self.infer_match_write_node(class_name, node, parse_result, scope)
            }
            Node::FlipFlopNode { .. } => {
                self.infer_flip_flop_node(class_name, node, parse_result, scope)
            }

            Node::LocalVariableReadNode { .. } => {
                self.infer_local_variable_read_node(class_name, node, scope)
            }

            Node::ItLocalVariableReadNode { .. } => {
                self.infer_it_local_variable_read_node(class_name, node, scope)
            }

            Node::LocalVariableWriteNode { .. } => {
                self.infer_local_variable_write_node(class_name, node, parse_result, scope)
            }

            Node::InstanceVariableReadNode { .. } => {
                self.infer_instance_variable_read_node(class_name, node, scope)
            }

            Node::InstanceVariableWriteNode { .. } => {
                self.infer_instance_variable_write_node(class_name, node, parse_result, scope)
            }

            Node::LocalVariableOrWriteNode { .. } => {
                self.infer_local_variable_or_write_node(class_name, node, parse_result, scope)
            }

            Node::LocalVariableAndWriteNode { .. } => {
                self.infer_local_variable_and_write_node(class_name, node, parse_result, scope)
            }

            Node::LocalVariableOperatorWriteNode { .. } => {
                self.infer_local_variable_operator_write_node(class_name, node, parse_result, scope)
            }
            Node::InstanceVariableOperatorWriteNode { .. } => self
                .infer_instance_variable_operator_write_node(class_name, node, parse_result, scope),
            Node::ConstantOperatorWriteNode { .. } => {
                self.infer_constant_operator_write_node(class_name, node, parse_result, scope)
            }

            Node::InstanceVariableOrWriteNode { .. } => {
                self.infer_instance_variable_or_write_node(class_name, node, parse_result, scope)
            }

            Node::InstanceVariableAndWriteNode { .. } => {
                self.infer_instance_variable_and_write_node(class_name, node, parse_result, scope)
            }

            Node::CallOrWriteNode { .. } => {
                self.infer_call_or_write_node(class_name, node, parse_result, scope)
            }
            Node::CallAndWriteNode { .. } => {
                self.infer_call_and_write_node(class_name, node, parse_result, scope)
            }
            Node::CallOperatorWriteNode { .. } => {
                self.infer_call_operator_write_node(class_name, node, parse_result, scope)
            }
            Node::IndexOrWriteNode { .. } => {
                self.infer_index_or_write_node(class_name, node, parse_result, scope)
            }
            Node::IndexAndWriteNode { .. } => {
                self.infer_index_and_write_node(class_name, node, parse_result, scope)
            }
            Node::IndexOperatorWriteNode { .. } => {
                self.infer_index_operator_write_node(class_name, node, parse_result, scope)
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

            Node::ElseNode { .. } => self.infer_else_node(class_name, node, parse_result, scope),

            Node::AndNode { .. } => self.infer_and_node(class_name, node, parse_result, scope),

            Node::OrNode { .. } => self.infer_or_node(class_name, node, parse_result, scope),

            Node::ParenthesesNode { .. } => {
                self.infer_parentheses_node(class_name, node, parse_result, scope)
            }

            Node::StatementsNode { .. } => {
                self.infer_statements_node(class_name, node, parse_result, scope)
            }

            Node::ReturnNode { .. } => {
                self.infer_return_node(class_name, node, parse_result, scope)
            }

            Node::ConstantReadNode { .. } => self.infer_constant_read_node(class_name, node, scope),

            Node::ConstantWriteNode { .. } => {
                self.infer_constant_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantOrWriteNode { .. } => {
                self.infer_constant_or_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantAndWriteNode { .. } => {
                self.infer_constant_and_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantPathWriteNode { .. } => {
                self.infer_constant_path_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantPathOrWriteNode { .. } => {
                self.infer_constant_path_or_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantPathAndWriteNode { .. } => {
                self.infer_constant_path_and_write_node(class_name, node, parse_result, scope)
            }
            Node::ConstantPathOperatorWriteNode { .. } => {
                self.infer_constant_path_operator_write_node(class_name, node, parse_result, scope)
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

            Node::WhileNode { .. } => self.infer_while_node(class_name, node, parse_result, scope),
            Node::UntilNode { .. } => self.infer_until_node(class_name, node, parse_result, scope),
            Node::ForNode { .. } => {
                let for_node = node.as_for_node().expect("must be ForNode");
                self.infer_for_type(class_name, &for_node, parse_result, scope)
            }

            Node::MultiWriteNode { .. } => {
                let mut scope_clone = scope.clone();
                self.process_multi_write(class_name, node, parse_result, &mut scope_clone)
            }

            Node::SplatNode { .. } => self.infer_splat_node(class_name, node, parse_result, scope),

            Node::ForwardingSuperNode { .. } => {
                self.infer_forwarding_super_node(class_name, node, parse_result, scope)
            }
            Node::SuperNode { .. } => self.infer_super_node(class_name, node, parse_result, scope),
            Node::ForwardingArgumentsNode { .. } => Type::Untyped,

            Node::LambdaNode { .. } => {
                self.infer_lambda_type(class_name, node, parse_result, scope)
            }

            Node::YieldNode { .. } => self.infer_yield_node(class_name, node, parse_result, scope),

            Node::ShareableConstantNode { .. } => {
                let shareable = node
                    .as_shareable_constant_node()
                    .expect("must be ShareableConstantNode");
                self.infer_node_type(class_name, &shareable.write(), parse_result, scope)
            }

            Node::PreExecutionNode { .. } => {
                self.infer_pre_execution_node(class_name, node, parse_result, scope)
            }

            Node::PostExecutionNode { .. } => {
                self.infer_post_execution_node(class_name, node, parse_result, scope)
            }

            Node::RedoNode { .. } | Node::RetryNode { .. } => Type::Bot,

            Node::ModuleNode { .. }
            | Node::RescueNode { .. }
            | Node::EnsureNode { .. }
            | Node::BlockNode { .. }
            | Node::ErrorRecoveryNode { .. } => Type::Untyped,

            Node::ClassVariableReadNode { .. } => {
                self.infer_class_variable_read_node(class_name, node, scope)
            }

            Node::ClassVariableWriteNode { .. } => {
                self.infer_class_variable_write_node(class_name, node, parse_result, scope)
            }

            Node::ClassVariableOrWriteNode { .. } => {
                self.infer_class_variable_or_write_node(class_name, node, parse_result, scope)
            }

            Node::ClassVariableAndWriteNode { .. } => {
                self.infer_class_variable_and_write_node(class_name, node, parse_result, scope)
            }

            Node::ClassVariableOperatorWriteNode { .. } => {
                self.infer_class_variable_operator_write_node(class_name, node, parse_result, scope)
            }

            Node::GlobalVariableWriteNode { .. } => {
                self.infer_global_variable_write_node(class_name, node, parse_result, scope)
            }

            Node::GlobalVariableOrWriteNode { .. } => {
                self.infer_global_variable_or_write_node(class_name, node, parse_result, scope)
            }

            Node::GlobalVariableAndWriteNode { .. } => {
                self.infer_global_variable_and_write_node(class_name, node, parse_result, scope)
            }

            Node::GlobalVariableOperatorWriteNode { .. } => self
                .infer_global_variable_operator_write_node(class_name, node, parse_result, scope),

            Node::BreakNode { .. } => self.infer_break_node(class_name, node, parse_result, scope),

            Node::NextNode { .. } => self.infer_next_node(class_name, node, parse_result, scope),

            Node::GlobalVariableReadNode { .. } => {
                self.infer_global_variable_read_node(class_name, node, scope)
            }

            Node::ConstantPathNode { .. } => {
                self.infer_constant_path_node(class_name, node, parse_result, scope)
            }

            _ => Type::Untyped,
        };
        self.apply_inline_assertion_for_node(node, parse_result.source(), inferred)
    }
}
