//! Whether statements leave the method or block.

use crate::inference::*;

#[derive(Default)]
struct CallNodeScan {
    found: bool,
}

impl CallNodeScan {
    fn finds(node: &Node<'_>) -> bool {
        let mut scan = Self::default();
        ruby_prism::Visit::visit(&mut scan, node);
        scan.found
    }
}

impl<'pr> ruby_prism::Visit<'pr> for CallNodeScan {
    fn visit_call_node(&mut self, _node: &ruby_prism::CallNode<'pr>) {
        self.found = true;
    }

    fn visit_yield_node(&mut self, _node: &ruby_prism::YieldNode<'pr>) {
        self.found = true;
    }

    fn visit_super_node(&mut self, _node: &ruby_prism::SuperNode<'pr>) {
        self.found = true;
    }

    fn visit_forwarding_super_node(&mut self, _node: &ruby_prism::ForwardingSuperNode<'pr>) {
        self.found = true;
    }
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn statements_always_exit(
        statements: &ruby_prism::StatementsNode<'_>,
    ) -> bool {
        statements
            .body()
            .iter()
            .last()
            .is_some_and(|n| Self::node_always_exits(&n))
    }

    fn block_always_returns_from_method(block: &ruby_prism::BlockNode<'_>) -> bool {
        block
            .body()
            .and_then(|body| body.as_statements_node())
            .and_then(|statements| statements.body().iter().last())
            .is_some_and(|node| matches!(node, Node::ReturnNode { .. }))
    }

    /// Whether control cannot reach the statement after `node`, deciding branches only from
    /// literal conditions. Inferred predicate types describe one state of a value that may
    /// change, which can prune a branch but must not discard the code that follows it.
    pub(in crate::inference) fn node_exits_by_literal_flow(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        match node {
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                self.statements_exit_by_literal_flow(class_name, &statements, parse_result, scope)
            }
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parentheses| parentheses.body())
                .is_some_and(|body| {
                    self.node_exits_by_literal_flow(class_name, &body, parse_result, scope)
                }),
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let truthiness = self.literal_condition_truthiness(&if_node.predicate());
                let else_exits = |this: &mut Self| {
                    if_node.subsequent().is_some_and(|subsequent| {
                        this.node_exits_by_literal_flow(
                            class_name,
                            &subsequent,
                            parse_result,
                            scope,
                        )
                    })
                };
                let then_exits = |this: &mut Self| {
                    if_node.statements().is_some_and(|statements| {
                        this.statements_exit_by_literal_flow(
                            class_name,
                            &statements,
                            parse_result,
                            scope,
                        )
                    })
                };
                match truthiness {
                    Some(true) => then_exits(self),
                    Some(false) => else_exits(self),
                    None => else_exits(self) && then_exits(self),
                }
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let truthiness = self.literal_condition_truthiness(&unless_node.predicate());
                let else_exits = |this: &mut Self| {
                    unless_node
                        .else_clause()
                        .and_then(|else_clause| else_clause.statements())
                        .is_some_and(|statements| {
                            this.statements_exit_by_literal_flow(
                                class_name,
                                &statements,
                                parse_result,
                                scope,
                            )
                        })
                };
                let body_exits = |this: &mut Self| {
                    unless_node.statements().is_some_and(|statements| {
                        this.statements_exit_by_literal_flow(
                            class_name,
                            &statements,
                            parse_result,
                            scope,
                        )
                    })
                };
                match truthiness {
                    Some(true) => else_exits(self),
                    Some(false) => body_exits(self),
                    None => else_exits(self) && body_exits(self),
                }
            }
            Node::ElseNode { .. } => node
                .as_else_node()
                .and_then(|else_node| else_node.statements())
                .is_some_and(|statements| {
                    self.statements_exit_by_literal_flow(
                        class_name,
                        &statements,
                        parse_result,
                        scope,
                    )
                }),
            Node::CaseNode { .. } => {
                let case_node = node.as_case_node().expect("must be CaseNode");
                self.case_exits_by_literal_flow(class_name, &case_node, parse_result, scope)
            }
            Node::AndNode { .. } => {
                let and_node = node.as_and_node().expect("must be AndNode");
                Self::syntactic_node_truthiness(&and_node.left()) == Some(true)
                    && self.node_exits_by_literal_flow(
                        class_name,
                        &and_node.right(),
                        parse_result,
                        scope,
                    )
            }
            Node::OrNode { .. } => {
                let or_node = node.as_or_node().expect("must be OrNode");
                Self::syntactic_node_truthiness(&or_node.left()) == Some(false)
                    && self.node_exits_by_literal_flow(
                        class_name,
                        &or_node.right(),
                        parse_result,
                        scope,
                    )
            }
            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                if begin_node.rescue_clause().is_none()
                    && begin_node.else_clause().is_none()
                    && begin_node.statements().is_some_and(|statements| {
                        self.statements_exit_by_literal_flow(
                            class_name,
                            &statements,
                            parse_result,
                            scope,
                        )
                    })
                {
                    return true;
                }
                self.node_always_exits_in_method_scope(class_name, scope, node)
            }
            _ => self.node_always_exits_in_method_scope(class_name, scope, node),
        }
    }

    fn statements_exit_by_literal_flow(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        statements.body().iter().any(|statement| {
            self.node_exits_by_literal_flow(class_name, &statement, parse_result, scope)
        })
    }

    fn case_exits_by_literal_flow(
        &mut self,
        class_name: &str,
        case_node: &ruby_prism::CaseNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let predicate = case_node.predicate();
        let subject_type = predicate
            .as_ref()
            .and_then(Self::literal_singleton_type_from_node);
        let is_literal_case = predicate.is_none() || subject_type.is_some();
        for condition in case_node.conditions().iter() {
            let Some(when_node) = condition.as_when_node() else {
                return false;
            };
            let matched = if is_literal_case {
                self.literal_when_result(
                    class_name,
                    predicate.is_some(),
                    subject_type.as_ref(),
                    &when_node,
                    parse_result,
                    scope,
                )
            } else {
                None
            };
            if matched == Some(false) {
                continue;
            }
            let body_exits = when_node.statements().is_some_and(|statements| {
                self.statements_exit_by_literal_flow(class_name, &statements, parse_result, scope)
            });
            if matched == Some(true) || !body_exits {
                return body_exits;
            }
        }
        case_node
            .else_clause()
            .and_then(|else_clause| else_clause.statements())
            .is_some_and(|statements| {
                self.statements_exit_by_literal_flow(class_name, &statements, parse_result, scope)
            })
    }

    pub(in crate::inference) fn literal_when_result(
        &mut self,
        class_name: &str,
        has_predicate: bool,
        subject_type: Option<&Type>,
        when_node: &ruby_prism::WhenNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<bool> {
        let all_literal = when_node.conditions().iter().all(|condition| {
            Self::literal_singleton_type_from_node(&condition).is_some()
                || condition.as_range_node().is_some()
        });
        if !all_literal {
            return None;
        }
        self.static_case_when_result(
            class_name,
            has_predicate,
            subject_type,
            when_node,
            parse_result,
            scope,
        )
        .0
    }

    /// `Kernel#loop` finishes on `break` or on a `StopIteration` from anything the body calls.
    fn kernel_loop_block_never_finishes(block: &ruby_prism::BlockNode<'_>) -> bool {
        let Some(statements) = block.body().and_then(|body| body.as_statements_node()) else {
            return false;
        };
        if !Self::statements_always_exit(&statements) {
            return false;
        }
        let statements = statements.as_node();
        let query = LoopExitQuery {
            recorded_breaks: false,
            nexts_leave: true,
        };
        !query.finds(&statements) && !CallNodeScan::finds(&statements)
    }

    pub(in crate::inference) fn type_never_returns(ty: &Type) -> bool {
        match ty {
            Type::Bot => true,
            Type::Union(parts) => !parts.is_empty() && parts.iter().all(Self::type_never_returns),
            _ => false,
        }
    }

    pub(in crate::inference) fn statement_assigns_bot(node: &Node<'_>, scope: &Scope) -> bool {
        let name = match node {
            Node::LocalVariableWriteNode { .. } => {
                let write = node
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                String::from_utf8_lossy(write.name().as_slice()).to_string()
            }
            Node::LocalVariableAndWriteNode { .. } => {
                let write = node
                    .as_local_variable_and_write_node()
                    .expect("must be LocalVariableAndWriteNode");
                String::from_utf8_lossy(write.name().as_slice()).to_string()
            }
            Node::LocalVariableOrWriteNode { .. } => {
                let write = node
                    .as_local_variable_or_write_node()
                    .expect("must be LocalVariableOrWriteNode");
                String::from_utf8_lossy(write.name().as_slice()).to_string()
            }
            Node::LocalVariableOperatorWriteNode { .. } => {
                let write = node
                    .as_local_variable_operator_write_node()
                    .expect("must be LocalVariableOperatorWriteNode");
                String::from_utf8_lossy(write.name().as_slice()).to_string()
            }
            _ => return false,
        };
        scope.get(&name).is_some_and(Self::type_never_returns)
    }

    pub(in crate::inference) fn call_sets_regexp_match_globals(method_name: &str) -> bool {
        matches!(
            method_name,
            "=~" | "match" | "sub" | "gsub" | "sub!" | "gsub!"
        )
    }

    pub(in crate::inference) fn when_sets_regexp_match_globals(
        when_node: &ruby_prism::WhenNode<'_>,
    ) -> bool {
        when_node.conditions().iter().any(|cond| {
            matches!(
                cond,
                Node::RegularExpressionNode { .. } | Node::InterpolatedRegularExpressionNode { .. }
            )
        })
    }

    pub(in crate::inference) fn record_raise_exception_from_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(call) = node.as_call_node() else {
            return;
        };
        let name = String::from_utf8_lossy(call.name().as_slice());
        if !matches!(name.as_ref(), "raise" | "fail") {
            return;
        }
        let is_current_self = call
            .receiver()
            .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }));
        if !is_current_self
            || self.registry.method_call_has_user_source_definition(
                class_name,
                &name,
                scope.singleton_dispatch,
            )
        {
            return;
        }
        let exception_class = call
            .arguments()
            .and_then(|arguments| arguments.arguments().iter().next())
            .filter(|argument| {
                matches!(
                    argument,
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                )
            })
            .and_then(|argument| {
                self.extract_rescue_exception_types(class_name, &argument, parse_result, scope)
                    .into_iter()
                    .next()
            });
        let has_unknown_exception = exception_class.is_none();
        let exception_type = exception_class.and_then(|exception_type| {
            let Type::Class(name) = &exception_type else {
                return None;
            };
            self.class_is_or_subclass_of_target(name.as_str(), "StandardError", &mut HashSet::new())
                .then_some(exception_type)
        });
        scope.record_exception_entry(exception_type, has_unknown_exception);
    }

    pub(in crate::inference) fn node_always_exits(node: &Node<'_>) -> bool {
        match node {
            Node::ReturnNode { .. }
            | Node::BreakNode { .. }
            | Node::NextNode { .. }
            | Node::RedoNode { .. }
            | Node::RetryNode { .. } => true,
            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                Self::begin_ensure_always_exits(&begin_node)
                    || begin_node
                        .statements()
                        .is_some_and(|statements| Self::statements_unrescuably_exit(&statements))
            }
            Node::RescueModifierNode { .. } => {
                let rescue_node = node
                    .as_rescue_modifier_node()
                    .expect("must be RescueModifierNode");
                Self::return_node_has_non_raising_arguments(&rescue_node.expression())
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let name = String::from_utf8_lossy(call.name().as_slice());
                matches!(name.as_ref(), "raise" | "fail" | "exit" | "abort")
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let then_exits = if_node
                    .statements()
                    .is_some_and(|s| Self::statements_always_exit(&s));
                let else_exits = if_node
                    .subsequent()
                    .is_some_and(|s| Self::node_always_exits(&s));
                then_exits && else_exits
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let body_exits = unless_node
                    .statements()
                    .is_some_and(|s| Self::statements_always_exit(&s));
                let else_exits = unless_node
                    .else_clause()
                    .and_then(|e| e.statements())
                    .is_some_and(|s| Self::statements_always_exit(&s));
                body_exits && else_exits
            }
            Node::CaseNode { .. } => {
                let case_node = node.as_case_node().expect("must be CaseNode");
                let all_when_bodies_exit = case_node.conditions().iter().all(|condition| {
                    if let Node::WhenNode { .. } = &condition {
                        condition
                            .as_when_node()
                            .and_then(|when_node| when_node.statements())
                            .is_some_and(|statements| Self::statements_always_exit(&statements))
                    } else {
                        false
                    }
                });
                let else_exits = case_node
                    .else_clause()
                    .and_then(|else_clause| else_clause.statements())
                    .is_some_and(|statements| Self::statements_always_exit(&statements));
                case_node.else_clause().is_some() && else_exits && all_when_bodies_exit
            }
            Node::CaseMatchNode { .. } => {
                let case_node = node.as_case_match_node().expect("must be CaseMatchNode");
                let all_in_bodies_exit = case_node.conditions().iter().all(|condition| {
                    if let Node::InNode { .. } = &condition {
                        condition
                            .as_in_node()
                            .and_then(|in_node| in_node.statements())
                            .is_some_and(|statements| Self::statements_always_exit(&statements))
                    } else {
                        false
                    }
                });
                let else_exits = case_node.else_clause().is_none()
                    || case_node
                        .else_clause()
                        .and_then(|else_clause| else_clause.statements())
                        .is_some_and(|statements| Self::statements_always_exit(&statements));
                all_in_bodies_exit && else_exits
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn node_always_exits_in_method_scope(
        &self,
        class_name: &str,
        scope: &Scope,
        node: &Node<'_>,
    ) -> bool {
        if let Node::UnlessNode { .. } = node {
            let unless_node = node.as_unless_node().expect("must be UnlessNode");
            let predicate = unless_node.predicate();
            let truthiness = Self::syntactic_node_truthiness(&predicate).or_else(|| {
                predicate
                    .as_local_variable_read_node()
                    .and_then(|read| {
                        let name = String::from_utf8_lossy(read.name().as_slice());
                        scope.get(name.as_ref())
                    })
                    .and_then(Self::node_truthiness)
            });
            match truthiness {
                Some(false) => {
                    return unless_node
                        .statements()
                        .is_some_and(|statements| Self::statements_always_exit(&statements));
                }
                Some(true) => {
                    return unless_node
                        .else_clause()
                        .and_then(|else_clause| else_clause.statements())
                        .is_some_and(|statements| Self::statements_always_exit(&statements));
                }
                None => {}
            }
        }
        if let Node::CallNode { .. } = node {
            let Some(call) = node.as_call_node() else {
                return Self::node_always_exits(node);
            };
            let method_name = String::from_utf8_lossy(call.name().as_slice());
            let is_current_self = call
                .receiver()
                .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }));
            let block_always_exits = call
                .block()
                .and_then(|block| block.as_block_node())
                .is_some_and(|block| Self::block_always_returns_from_method(&block));
            if is_current_self
                && method_name == "loop"
                && call.arguments().is_none()
                && call
                    .block()
                    .and_then(|block| block.as_block_node())
                    .is_some_and(|block| Self::kernel_loop_block_never_finishes(&block))
                && !self
                    .registry
                    .has_any_method_variant(class_name, &method_name)
            {
                return true;
            }
            if is_current_self
                && block_always_exits
                && self
                    .registry
                    .lookup_method_block_meta(class_name, &method_name, scope.singleton_dispatch)
                    .is_some_and(|meta| meta.yields_at_least_once)
            {
                return true;
            }
            if is_current_self
                && matches!(method_name.as_ref(), "raise" | "fail" | "exit" | "abort")
                && self.registry.method_call_has_user_source_definition(
                    class_name,
                    &method_name,
                    scope.singleton_dispatch,
                )
            {
                return false;
            }
        }
        Self::node_always_exits(node)
    }

    pub(in crate::inference) fn call_argument_always_exits(
        &self,
        class_name: &str,
        scope: &Scope,
        call: &ruby_prism::CallNode<'_>,
    ) -> bool {
        call.arguments().is_some_and(|arguments| {
            arguments.arguments().iter().any(|argument| match argument {
                Node::KeywordHashNode { .. } => {
                    let keyword_hash = argument
                        .as_keyword_hash_node()
                        .expect("must be KeywordHashNode");
                    keyword_hash.elements().iter().any(|element| match element {
                        Node::AssocNode { .. } => {
                            let association = element.as_assoc_node().expect("must be AssocNode");
                            self.node_always_exits_in_method_scope(
                                class_name,
                                scope,
                                &association.key(),
                            ) || self.node_always_exits_in_method_scope(
                                class_name,
                                scope,
                                &association.value(),
                            )
                        }
                        _ => self.node_always_exits_in_method_scope(class_name, scope, &element),
                    })
                }
                Node::SplatNode { .. } => argument
                    .as_splat_node()
                    .and_then(|splat| splat.expression())
                    .is_some_and(|expression| {
                        self.node_always_exits_in_method_scope(class_name, scope, &expression)
                    }),
                _ => self.node_always_exits_in_method_scope(class_name, scope, &argument),
            })
        })
    }

    pub(in crate::inference) fn node_is_implicit_self_method_call(node: &Node<'_>) -> bool {
        node.as_call_node().is_some_and(|call| {
            call.receiver()
                .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }))
        })
    }

    pub(in crate::inference) fn call_arguments_include_bot_implicit_self_call(
        &self,
        call: &ruby_prism::CallNode<'_>,
        positional_types: &[Type],
        keyword_types: &HashMap<String, Type>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        let Some(arguments) = call.arguments() else {
            return false;
        };

        let mut positional_index: usize = 0;
        let mut positional_indices_match = true;
        for argument in arguments.arguments().iter() {
            match argument {
                Node::KeywordHashNode { .. } => {
                    let Some(keyword_hash) = argument.as_keyword_hash_node() else {
                        continue;
                    };
                    let is_positional_hash = keyword_hash.elements().iter().any(|element| {
                        element.as_assoc_node().is_some_and(|association| {
                            Self::node_to_symbol_or_label(&association.key(), parse_result)
                                .is_none()
                        })
                    });
                    if is_positional_hash {
                        let Some(next_index) = positional_index.checked_add(1) else {
                            return false;
                        };
                        positional_index = next_index;
                        continue;
                    }

                    for element in keyword_hash.elements().iter() {
                        let Some(association) = element.as_assoc_node() else {
                            continue;
                        };
                        let Some(name) =
                            Self::node_to_symbol_or_label(&association.key(), parse_result)
                        else {
                            continue;
                        };
                        if keyword_types.get(&name) == Some(&Type::Bot)
                            && Self::node_is_implicit_self_method_call(&association.value())
                        {
                            return true;
                        }
                    }
                }
                Node::SplatNode { .. } => {
                    if positional_indices_match
                        && positional_types.get(positional_index) == Some(&Type::Bot)
                        && argument
                            .as_splat_node()
                            .and_then(|splat| splat.expression())
                            .is_some_and(|expression| {
                                Self::node_is_implicit_self_method_call(&expression)
                            })
                    {
                        return true;
                    }
                    positional_indices_match = false;
                }
                Node::ForwardingArgumentsNode { .. } => positional_indices_match = false,
                _ => {
                    if positional_indices_match
                        && positional_types.get(positional_index) == Some(&Type::Bot)
                        && Self::node_is_implicit_self_method_call(&argument)
                    {
                        return true;
                    }
                    let Some(next_index) = positional_index.checked_add(1) else {
                        return false;
                    };
                    positional_index = next_index;
                }
            }
        }
        false
    }

    /// The expression inside `def (expr).name`; prism keeps it as the parentheses body.
    pub(in crate::inference) fn def_receiver_expression<'pr>(
        receiver: &Node<'pr>,
    ) -> Option<Node<'pr>> {
        let body = receiver.as_parentheses_node()?.body()?;
        match body.as_statements_node() {
            Some(_) => Self::single_parenthesized_expression(receiver),
            None => Some(body),
        }
    }

    fn single_parenthesized_expression<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
        let body = node.as_parentheses_node()?.body()?;
        let mut statements = body.as_statements_node()?.body().iter();
        let statement = statements.next()?;
        statements.next().is_none().then_some(statement)
    }

    /// `x && return` style exits are statements in all but syntax: record them like one.
    /// Returns whether `right` is itself such an exit.
    pub(in crate::inference) fn record_short_circuit_control(
        &mut self,
        class_name: &str,
        right: &Node<'_>,
        parse_result: &ParseResult<'_>,
        right_scope: &Scope,
        scope: &mut Scope,
    ) -> bool {
        if let Some(inner) = Self::single_parenthesized_expression(right) {
            return self.record_short_circuit_control(
                class_name,
                &inner,
                parse_result,
                right_scope,
                scope,
            );
        }
        match right {
            Node::ReturnNode { .. } => {
                let arguments = right.as_return_node().and_then(|node| node.arguments());
                let ty = self.infer_control_arguments_type(
                    class_name,
                    arguments,
                    parse_result,
                    right_scope,
                );
                scope.add_return_type(ty);
                true
            }
            Node::BreakNode { .. } => {
                let arguments = right.as_break_node().and_then(|node| node.arguments());
                let ty = self.infer_control_arguments_type(
                    class_name,
                    arguments,
                    parse_result,
                    right_scope,
                );
                scope.add_break_type(ty, &right_scope.locals);
                true
            }
            Node::NextNode { .. } => {
                let arguments = right.as_next_node().and_then(|node| node.arguments());
                let ty = self.infer_control_arguments_type(
                    class_name,
                    arguments,
                    parse_result,
                    right_scope,
                );
                scope.add_next_type(ty, &right_scope.locals);
                true
            }
            Node::AndNode { .. } => {
                let inner = right.as_and_node().expect("must be AndNode").right();
                self.record_short_circuit_control(
                    class_name,
                    &inner,
                    parse_result,
                    right_scope,
                    scope,
                );
                false
            }
            Node::OrNode { .. } => {
                let inner = right.as_or_node().expect("must be OrNode").right();
                self.record_short_circuit_control(
                    class_name,
                    &inner,
                    parse_result,
                    right_scope,
                    scope,
                );
                false
            }
            _ => false,
        }
    }

    /// `x = a || return` leaves the method through the right side when `a` is falsy. The assigned
    /// value is typed without a mutable scope, so record that exit here.
    pub(in crate::inference) fn record_assigned_short_circuit_control(
        &mut self,
        class_name: &str,
        value: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if let Some(inner) = Self::single_parenthesized_expression(value) {
            return self.record_assigned_short_circuit_control(
                class_name,
                &inner,
                parse_result,
                scope,
            );
        }
        let (left, right, outcome) = match value {
            Node::OrNode { .. } => {
                let or_node = value.as_or_node().expect("must be OrNode");
                (or_node.left(), or_node.right(), ConditionOutcome::Falsy)
            }
            Node::AndNode { .. } => {
                let and_node = value.as_and_node().expect("must be AndNode");
                (and_node.left(), and_node.right(), ConditionOutcome::Truthy)
            }
            _ => return,
        };
        let mut right_scope = scope.fork_for_branch();
        self.apply_condition_effects(class_name, &left, outcome, parse_result, &mut right_scope);
        self.record_short_circuit_control(class_name, &right, parse_result, &right_scope, scope);
    }

    pub(in crate::inference) fn return_node_has_non_raising_arguments(node: &Node<'_>) -> bool {
        let Some(return_node) = node.as_return_node() else {
            return false;
        };
        return_node.arguments().is_none_or(|arguments| {
            arguments.arguments().iter().all(|argument| {
                matches!(
                    argument,
                    Node::FalseNode { .. }
                        | Node::FloatNode { .. }
                        | Node::ImaginaryNode { .. }
                        | Node::IntegerNode { .. }
                        | Node::NilNode { .. }
                        | Node::RationalNode { .. }
                        | Node::StringNode { .. }
                        | Node::SymbolNode { .. }
                        | Node::TrueNode { .. }
                )
            })
        })
    }

    fn statements_unrescuably_exit(statements: &ruby_prism::StatementsNode<'_>) -> bool {
        let mut body = statements.body().iter();
        body.next()
            .is_some_and(|node| Self::return_node_has_non_raising_arguments(&node))
            && body.next().is_none()
    }

    pub(in crate::inference) fn begin_ensure_always_exits(
        begin_node: &ruby_prism::BeginNode<'_>,
    ) -> bool {
        begin_node
            .ensure_clause()
            .and_then(|ensure_clause| ensure_clause.statements())
            .is_some_and(|statements| Self::statements_always_exit(&statements))
    }
}
