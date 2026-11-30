//! What a method body yields and when it needs a block.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(crate) fn collect_separate_yield_block_params(&mut self, root: &Node<'_>) {
        self.separate_yield_block_params = block_flow::separate_yield_block_params(root);
    }

    /// An Enumerator that yields several values per step reaches the block as one packed
    /// tuple; a block that takes them as separate arguments sees its parts instead.
    pub(in crate::inference) fn separately_yielded_param_types<'t>(
        &self,
        params_node: &Node<'_>,
        param_types: &'t [Type],
    ) -> std::borrow::Cow<'t, [Type]> {
        if let [Type::Tuple(parts)] = param_types
            && parts.len() > 1
            && self
                .separate_yield_block_params
                .contains(&params_node.location().start_offset())
        {
            std::borrow::Cow::Owned(parts.clone())
        } else {
            std::borrow::Cow::Borrowed(param_types)
        }
    }

    pub(in crate::inference) fn source_defined_each_info(
        &self,
        class_name: &str,
        collection_type: &Type,
    ) -> Option<(IterationCardinality, Type)> {
        let receiver_class = self.type_to_class_name(collection_type)?;
        let receiver_class = self
            .registry
            .resolve_class_name_for_type_name(&receiver_class, class_name)
            .unwrap_or(receiver_class);
        let (owner, is_singleton) = self
            .registry
            .resolve_method_call_owners(&receiver_class, "each", false)
            .into_iter()
            .next()?;
        let method = self
            .registry
            .lookup_method_def(&owner, "each", is_singleton)?;
        if method.origin.is_rbs_file_source() || method.origin.is_synthetic_dsl() {
            return None;
        }
        let meta = self
            .registry
            .lookup_method_block_meta(&owner, "each", is_singleton)?;
        let can_yield =
            meta.yields || !meta.yield_param_types.is_empty() || meta.forwarded_block.is_some();
        let cardinality = if meta.yields_at_least_once {
            IterationCardinality::AtLeastOnce
        } else if can_yield {
            IterationCardinality::Maybe
        } else {
            IterationCardinality::Never
        };
        let target_type = if meta.forwarded_block.is_some() && meta.yield_param_types.is_empty() {
            Type::Untyped
        } else {
            match meta.yield_param_types.as_slice() {
                [] => Type::Nil,
                [single] => single.clone(),
                params => Type::Tuple(params.to_vec()),
            }
        };
        Some((cardinality, target_type))
    }

    pub(in crate::inference) fn method_body_yields_at_least_once(
        body: &Node<'_>,
        block_param_name: Option<&str>,
    ) -> bool {
        Self::node_yield_summary(body, block_param_name).0
    }

    fn statements_yield_summary(
        statements: &ruby_prism::StatementsNode<'_>,
        block_param_name: Option<&str>,
    ) -> (bool, bool) {
        for statement in statements.body().iter() {
            let (guarantees_yield, may_exit_before_yield) =
                Self::node_yield_summary(&statement, block_param_name);
            if guarantees_yield || may_exit_before_yield {
                return (guarantees_yield, may_exit_before_yield);
            }
        }
        (false, false)
    }

    fn node_yield_summary(node: &Node<'_>, block_param_name: Option<&str>) -> (bool, bool) {
        match node {
            Node::YieldNode { .. } => (true, false),
            Node::ReturnNode { .. }
            | Node::BreakNode { .. }
            | Node::NextNode { .. }
            | Node::RedoNode { .. }
            | Node::RetryNode { .. } => (false, true),
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let calls_block_param = block_param_name.is_some_and(|name| {
                    matches!(call.name().as_slice(), b"call" | b"[]" | b"yield")
                        && call.receiver().is_some_and(|receiver| {
                            receiver
                                .as_local_variable_read_node()
                                .is_some_and(|read| read.name().as_slice() == name.as_bytes())
                        })
                });
                (
                    calls_block_param,
                    !calls_block_param
                        && matches!(
                            String::from_utf8_lossy(call.name().as_slice()).as_ref(),
                            "raise" | "fail" | "exit" | "abort" | "throw"
                        ),
                )
            }
            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                let summary = begin_node
                    .statements()
                    .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                    .unwrap_or((false, false));
                if begin_node.rescue_clause().is_some() {
                    (false, summary.1)
                } else {
                    summary
                }
            }
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                Self::statements_yield_summary(&statements, block_param_name)
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let then_summary = if_node
                    .statements()
                    .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                    .unwrap_or((false, false));
                let else_summary = if_node
                    .subsequent()
                    .map(|subsequent| Self::node_yield_summary(&subsequent, block_param_name))
                    .unwrap_or((false, false));
                (
                    then_summary.0 && else_summary.0,
                    then_summary.1 || else_summary.1,
                )
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let then_summary = unless_node
                    .statements()
                    .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                    .unwrap_or((false, false));
                let else_summary = unless_node
                    .else_clause()
                    .and_then(|else_clause| else_clause.statements())
                    .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                    .unwrap_or((false, false));
                (
                    then_summary.0 && else_summary.0,
                    then_summary.1 || else_summary.1,
                )
            }
            Node::ElseNode { .. } => node
                .as_else_node()
                .and_then(|else_node| else_node.statements())
                .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                .unwrap_or((false, false)),
            Node::CaseNode { .. } => {
                let case_node = node.as_case_node().expect("must be CaseNode");
                let branch_summaries = case_node.conditions().iter().map(|condition| {
                    condition
                        .as_when_node()
                        .and_then(|when_node| when_node.statements())
                        .map(|statements| {
                            Self::statements_yield_summary(&statements, block_param_name)
                        })
                        .unwrap_or((false, false))
                });
                let else_summary = case_node
                    .else_clause()
                    .and_then(|else_clause| else_clause.statements())
                    .map(|statements| Self::statements_yield_summary(&statements, block_param_name))
                    .unwrap_or((false, false));
                let mut guarantees_yield = else_summary.0;
                let mut may_exit_before_yield = else_summary.1;
                for (branch_guarantees_yield, branch_may_exit_before_yield) in branch_summaries {
                    guarantees_yield &= branch_guarantees_yield;
                    may_exit_before_yield |= branch_may_exit_before_yield;
                }
                (guarantees_yield, may_exit_before_yield)
            }
            _ => (false, false),
        }
    }

    pub(in crate::inference) fn block_given_guard_is_trusted(
        &self,
        class_name: &str,
        method_is_singleton: bool,
    ) -> bool {
        if self.registry.has_source_block_given_override()
            || self.external_rbs.is_some_and(|external| {
                external.has_source_block_given_override()
                    || external.method_call_has_user_source_definition(
                        class_name,
                        "block_given?",
                        method_is_singleton,
                    )
            })
        {
            return false;
        }
        !self.registry.method_call_has_user_source_definition(
            class_name,
            "block_given?",
            method_is_singleton,
        )
    }

    pub(in crate::inference) fn method_body_yield_requires_block(
        &mut self,
        class_name: &str,
        body: &Node<'_>,
        block_param_name: Option<&str>,
        block_param_written: bool,
        method_is_singleton: bool,
    ) -> Option<bool> {
        let mut found_yield = false;
        let trust_block_given_guard =
            self.block_given_guard_is_trusted(class_name, method_is_singleton);
        let trust_block_param_guard = block_param_name.is_some() && !block_param_written;
        let requires_block = Self::node_yield_requires_block(
            body,
            block_param_name,
            false,
            trust_block_given_guard,
            trust_block_param_guard,
            &mut found_yield,
        );
        found_yield.then_some(requires_block)
    }

    fn node_yield_requires_block(
        node: &Node<'_>,
        block_param_name: Option<&str>,
        guarded_by_block_given: bool,
        trust_block_given_guard: bool,
        trust_block_param_guard: bool,
        found_yield: &mut bool,
    ) -> bool {
        match node {
            Node::YieldNode { .. } => {
                *found_yield = true;
                !guarded_by_block_given
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let calls_block_param = block_param_name.is_some_and(|name| {
                    matches!(call.name().as_slice(), b"call" | b"[]" | b"yield")
                        && call.receiver().is_some_and(|receiver| {
                            receiver
                                .as_local_variable_read_node()
                                .is_some_and(|read| read.name().as_slice() == name.as_bytes())
                        })
                });
                let mut requires_block = if calls_block_param {
                    *found_yield = true;
                    !guarded_by_block_given
                } else {
                    let mut requires_block = false;
                    if let Some(receiver) = call.receiver() {
                        requires_block |= Self::node_yield_requires_block(
                            &receiver,
                            block_param_name,
                            guarded_by_block_given,
                            trust_block_given_guard,
                            trust_block_param_guard,
                            found_yield,
                        );
                    }
                    if let Some(arguments) = call.arguments() {
                        for argument in arguments.arguments().iter() {
                            requires_block |= Self::node_yield_requires_block(
                                &argument,
                                block_param_name,
                                guarded_by_block_given,
                                trust_block_given_guard,
                                trust_block_param_guard,
                                found_yield,
                            );
                        }
                    }
                    requires_block
                };
                if let Some(block) = call.block().and_then(|block| block.as_block_node())
                    && let Some(body) = block.body()
                {
                    let shadows_block_param = block_param_name.is_some_and(|name| {
                        block.parameters().is_some_and(|parameters| {
                            let mut names = HashSet::new();
                            Self::collect_block_param_names(&parameters, &mut names);
                            names.contains(name)
                        })
                    });
                    let nested_block_param_name =
                        (!shadows_block_param).then_some(block_param_name).flatten();
                    requires_block |= Self::node_yield_requires_block(
                        &body,
                        nested_block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard && !shadows_block_param,
                        found_yield,
                    );
                }
                requires_block
            }
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                let mut current_guard = guarded_by_block_given;
                let mut requires_block = false;
                for statement in statements.body().iter() {
                    requires_block |= Self::node_yield_requires_block(
                        &statement,
                        block_param_name,
                        current_guard,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    );
                    current_guard |= Self::node_establishes_block_guard(
                        &statement,
                        trust_block_given_guard,
                        block_param_name,
                        trust_block_param_guard,
                    );
                }
                requires_block
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let predicate = if_node.predicate();
                let block_given_condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let predicate_requires = Self::node_yield_requires_block(
                    &predicate,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let then_requires = if_node.statements().is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(true),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                let else_requires = if_node.subsequent().is_some_and(|subsequent| {
                    Self::node_yield_requires_block(
                        &subsequent,
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(false),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                predicate_requires || then_requires || else_requires
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let predicate = unless_node.predicate();
                let block_given_condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let predicate_requires = Self::node_yield_requires_block(
                    &predicate,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let then_requires = unless_node.statements().is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(false),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                let else_requires = unless_node.else_clause().is_some_and(|else_clause| {
                    Self::node_yield_requires_block(
                        &else_clause.as_node(),
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(true),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                predicate_requires || then_requires || else_requires
            }
            Node::ElseNode { .. } => node
                .as_else_node()
                .and_then(|else_node| else_node.statements())
                .is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                }),
            Node::BeginNode { .. } => {
                let begin_node = node.as_begin_node().expect("must be BeginNode");
                let statements_require = begin_node.statements().is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                let rescue_reachable_without_block = begin_node.rescue_clause().is_some()
                    && begin_node.statements().is_some_and(|statements| {
                        Self::node_may_raise_without_block(
                            &statements.as_node(),
                            block_param_name,
                            trust_block_given_guard,
                            trust_block_param_guard,
                        )
                        .0
                    });
                let mut rescue_requires = false;
                if rescue_reachable_without_block {
                    let mut rescue_clause = begin_node.rescue_clause();
                    while let Some(rescue_node) = rescue_clause {
                        rescue_requires |= rescue_node.statements().is_some_and(|statements| {
                            Self::node_yield_requires_block(
                                &statements.as_node(),
                                block_param_name,
                                guarded_by_block_given,
                                trust_block_given_guard,
                                trust_block_param_guard,
                                found_yield,
                            )
                        });
                        rescue_clause = rescue_node.subsequent();
                    }
                }
                let else_requires = begin_node.else_clause().is_some_and(|else_clause| {
                    Self::node_yield_requires_block(
                        &else_clause.as_node(),
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                let ensure_requires = begin_node.ensure_clause().is_some_and(|ensure_clause| {
                    Self::node_yield_requires_block(
                        &ensure_clause.as_node(),
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                statements_require || rescue_requires || else_requires || ensure_requires
            }
            // A yield in the block passed to `super` yields to this method's block.
            Node::SuperNode { .. } | Node::ForwardingSuperNode { .. } => {
                let (arguments, block) = match node {
                    Node::SuperNode { .. } => {
                        let super_node = node.as_super_node().expect("must be SuperNode");
                        (super_node.arguments(), super_node.block())
                    }
                    _ => {
                        let super_node = node
                            .as_forwarding_super_node()
                            .expect("must be ForwardingSuperNode");
                        (None, super_node.block().map(|block| block.as_node()))
                    }
                };
                let mut requires_block = false;
                for argument in arguments.iter().flat_map(|args| args.arguments().iter()) {
                    requires_block |= Self::node_yield_requires_block(
                        &argument,
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    );
                }
                if let Some(body) = block
                    .and_then(|block| block.as_block_node())
                    .and_then(|block| block.body())
                {
                    requires_block |= Self::node_yield_requires_block(
                        &body,
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    );
                }
                requires_block
            }
            Node::WhileNode { .. } => {
                let while_node = node.as_while_node().expect("must be WhileNode");
                let predicate = while_node.predicate();
                let block_given_condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let predicate_requires = Self::node_yield_requires_block(
                    &predicate,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let body_requires = while_node.statements().is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(true),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                predicate_requires || body_requires
            }
            Node::UntilNode { .. } => {
                let until_node = node.as_until_node().expect("must be UntilNode");
                let predicate = until_node.predicate();
                let block_given_condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let predicate_requires = Self::node_yield_requires_block(
                    &predicate,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let body_requires = until_node.statements().is_some_and(|statements| {
                    Self::node_yield_requires_block(
                        &statements.as_node(),
                        block_param_name,
                        guarded_by_block_given || block_given_condition == Some(false),
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                predicate_requires || body_requires
            }
            Node::AndNode { .. } => {
                let and_node = node.as_and_node().expect("must be AndNode");
                let left = and_node.left();
                let left_requires = Self::node_yield_requires_block(
                    &left,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let right_guard = Self::block_availability_condition(
                    &left,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let right_requires = Self::node_yield_requires_block(
                    &and_node.right(),
                    block_param_name,
                    guarded_by_block_given || right_guard == Some(true),
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                left_requires || right_requires
            }
            Node::OrNode { .. } => {
                let or_node = node.as_or_node().expect("must be OrNode");
                let left = or_node.left();
                let left_requires = Self::node_yield_requires_block(
                    &left,
                    block_param_name,
                    guarded_by_block_given,
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                let right_guard = Self::block_availability_condition(
                    &left,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                let right_requires = Self::node_yield_requires_block(
                    &or_node.right(),
                    block_param_name,
                    guarded_by_block_given || right_guard == Some(false),
                    trust_block_given_guard,
                    trust_block_param_guard,
                    found_yield,
                );
                left_requires || right_requires
            }
            Node::CaseNode { .. } => {
                let case_node = node.as_case_node().expect("must be CaseNode");
                let predicate = case_node.predicate();
                let predicate_availability = predicate.as_ref().and_then(|predicate| {
                    Self::block_availability_condition(
                        predicate,
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    )
                });
                let mut requires_block = predicate.as_ref().is_some_and(|predicate| {
                    Self::node_yield_requires_block(
                        predicate,
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    )
                });
                let conditions: Vec<Node<'_>> = case_node.conditions().iter().collect();
                let has_single_condition = conditions.len() == 1;
                let mut only_branch_availability = None;
                for condition in conditions {
                    let Some(when_node) = condition.as_when_node() else {
                        requires_block |= Self::node_yield_requires_block(
                            &condition,
                            block_param_name,
                            guarded_by_block_given,
                            trust_block_given_guard,
                            trust_block_param_guard,
                            found_yield,
                        );
                        only_branch_availability = None;
                        continue;
                    };
                    let branch_availabilities: Vec<Option<bool>> = when_node
                        .conditions()
                        .iter()
                        .map(|condition| {
                            if let Some(predicate_availability) = predicate_availability {
                                let condition_truth = match condition {
                                    Node::TrueNode { .. } => Some(true),
                                    Node::FalseNode { .. } | Node::NilNode { .. } => Some(false),
                                    _ => None,
                                };
                                condition_truth.map(|truth| {
                                    if truth {
                                        predicate_availability
                                    } else {
                                        !predicate_availability
                                    }
                                })
                            } else {
                                Self::block_availability_condition(
                                    &condition,
                                    block_param_name,
                                    trust_block_given_guard,
                                    trust_block_param_guard,
                                )
                            }
                        })
                        .collect();
                    let branch_availability = branch_availabilities
                        .first()
                        .copied()
                        .flatten()
                        .filter(|availability| {
                            branch_availabilities
                                .iter()
                                .all(|candidate| *candidate == Some(*availability))
                        });
                    if has_single_condition {
                        only_branch_availability = branch_availability;
                    }
                    if let Some(statements) = when_node.statements() {
                        requires_block |= Self::node_yield_requires_block(
                            &statements.as_node(),
                            block_param_name,
                            guarded_by_block_given || branch_availability == Some(true),
                            trust_block_given_guard,
                            trust_block_param_guard,
                            found_yield,
                        );
                    }
                }
                if let Some(else_clause) = case_node.else_clause() {
                    let else_guard = only_branch_availability.map(|availability| !availability);
                    if let Some(statements) = else_clause.statements() {
                        requires_block |= Self::node_yield_requires_block(
                            &statements.as_node(),
                            block_param_name,
                            guarded_by_block_given || else_guard == Some(true),
                            trust_block_given_guard,
                            trust_block_param_guard,
                            found_yield,
                        );
                    }
                }
                requires_block
            }
            _ => {
                let mut requires_block = false;
                for child in Self::yield_scan_children(node) {
                    requires_block |= Self::node_yield_requires_block(
                        &child,
                        block_param_name,
                        guarded_by_block_given,
                        trust_block_given_guard,
                        trust_block_param_guard,
                        found_yield,
                    );
                }
                requires_block
            }
        }
    }

    /// Children evaluated in order with no branching, such as an assigned value or a returned value.
    pub(in crate::inference) fn yield_scan_children<'pr>(node: &Node<'pr>) -> Vec<Node<'pr>> {
        match node {
            Node::LocalVariableWriteNode { .. } => {
                vec![node.as_local_variable_write_node().unwrap().value()]
            }
            Node::LocalVariableOperatorWriteNode { .. } => {
                vec![
                    node.as_local_variable_operator_write_node()
                        .unwrap()
                        .value(),
                ]
            }
            Node::InstanceVariableWriteNode { .. } => {
                vec![node.as_instance_variable_write_node().unwrap().value()]
            }
            Node::InstanceVariableOperatorWriteNode { .. } => {
                vec![
                    node.as_instance_variable_operator_write_node()
                        .unwrap()
                        .value(),
                ]
            }
            Node::ReturnNode { .. } => node
                .as_return_node()
                .unwrap()
                .arguments()
                .map(|args| args.arguments().iter().collect())
                .unwrap_or_default(),
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .unwrap()
                .body()
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn node_may_raise_without_block(
        node: &Node<'_>,
        block_param_name: Option<&str>,
        trust_block_given_guard: bool,
        trust_block_param_guard: bool,
    ) -> (bool, bool) {
        match node {
            Node::YieldNode { .. } => (true, false),
            Node::ArrayNode { .. } => {
                let array = node.as_array_node().expect("must be ArrayNode");
                let mut may_raise = false;
                for element in array.elements().iter() {
                    let (element_may_raise, can_continue) = Self::node_may_raise_without_block(
                        &element,
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    );
                    may_raise |= element_may_raise;
                    if !can_continue {
                        return (may_raise, false);
                    }
                }
                (may_raise, true)
            }
            Node::HashNode { .. } => {
                let hash = node.as_hash_node().expect("must be HashNode");
                let mut may_raise = false;
                for element in hash.elements().iter() {
                    let Some(association) = element.as_assoc_node() else {
                        return (true, true);
                    };
                    for value in [association.key(), association.value()] {
                        let (value_may_raise, can_continue) = Self::node_may_raise_without_block(
                            &value,
                            block_param_name,
                            trust_block_given_guard,
                            trust_block_param_guard,
                        );
                        may_raise |= value_may_raise;
                        if !can_continue {
                            return (may_raise, false);
                        }
                    }
                }
                (may_raise, true)
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let calls_block_param = block_param_name.is_some_and(|name| {
                    matches!(call.name().as_slice(), b"call" | b"[]" | b"yield")
                        && call.receiver().is_some_and(|receiver| {
                            receiver
                                .as_local_variable_read_node()
                                .is_some_and(|read| read.name().as_slice() == name.as_bytes())
                        })
                });
                if calls_block_param || call.name().as_slice() == b"raise" {
                    (true, false)
                } else if trust_block_given_guard
                    && call.name().as_slice() == b"block_given?"
                    && call.receiver().is_none()
                    && call
                        .arguments()
                        .is_none_or(|arguments| arguments.arguments().is_empty())
                {
                    (false, true)
                } else if call.name().as_slice() == b"!" {
                    call.receiver()
                        .map(|receiver| {
                            Self::node_may_raise_without_block(
                                &receiver,
                                block_param_name,
                                trust_block_given_guard,
                                trust_block_param_guard,
                            )
                        })
                        .unwrap_or((false, true))
                } else {
                    (true, true)
                }
            }
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node().expect("must be StatementsNode");
                let mut may_raise = false;
                for statement in statements.body().iter() {
                    let (statement_may_raise, can_continue) = Self::node_may_raise_without_block(
                        &statement,
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    );
                    may_raise |= statement_may_raise;
                    if !can_continue {
                        return (may_raise, false);
                    }
                }
                (may_raise, true)
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                let predicate = if_node.predicate();
                let predicate_flow = Self::node_may_raise_without_block(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                if !predicate_flow.1 {
                    return predicate_flow;
                }
                let condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                )
                .or_else(|| Self::syntactic_node_truthiness(&predicate));
                let then_flow = if condition != Some(true) {
                    if_node
                        .statements()
                        .map(|statements| {
                            Self::node_may_raise_without_block(
                                &statements.as_node(),
                                block_param_name,
                                trust_block_given_guard,
                                trust_block_param_guard,
                            )
                        })
                        .unwrap_or((false, true))
                } else {
                    (false, true)
                };
                let else_flow = if condition != Some(false) {
                    if_node
                        .subsequent()
                        .map(|subsequent| {
                            Self::node_may_raise_without_block(
                                &subsequent,
                                block_param_name,
                                trust_block_given_guard,
                                trust_block_param_guard,
                            )
                        })
                        .unwrap_or((false, true))
                } else {
                    (false, true)
                };
                (
                    predicate_flow.0 || then_flow.0 || else_flow.0,
                    then_flow.1 || else_flow.1,
                )
            }
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                let predicate = unless_node.predicate();
                let predicate_flow = Self::node_may_raise_without_block(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                );
                if !predicate_flow.1 {
                    return predicate_flow;
                }
                let condition = Self::block_availability_condition(
                    &predicate,
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                )
                .or_else(|| Self::syntactic_node_truthiness(&predicate));
                let then_flow = if condition != Some(false) {
                    unless_node
                        .statements()
                        .map(|statements| {
                            Self::node_may_raise_without_block(
                                &statements.as_node(),
                                block_param_name,
                                trust_block_given_guard,
                                trust_block_param_guard,
                            )
                        })
                        .unwrap_or((false, true))
                } else {
                    (false, true)
                };
                let else_flow = if condition != Some(true) {
                    unless_node
                        .else_clause()
                        .map(|else_clause| {
                            Self::node_may_raise_without_block(
                                &else_clause.as_node(),
                                block_param_name,
                                trust_block_given_guard,
                                trust_block_param_guard,
                            )
                        })
                        .unwrap_or((false, true))
                } else {
                    (false, true)
                };
                (
                    predicate_flow.0 || then_flow.0 || else_flow.0,
                    then_flow.1 || else_flow.1,
                )
            }
            Node::ReturnNode { .. } => {
                let Some(return_node) = node.as_return_node() else {
                    return (true, false);
                };
                let mut may_raise = false;
                if let Some(arguments) = return_node.arguments() {
                    for argument in arguments.arguments().iter() {
                        let (argument_may_raise, can_continue) = Self::node_may_raise_without_block(
                            &argument,
                            block_param_name,
                            trust_block_given_guard,
                            trust_block_param_guard,
                        );
                        may_raise |= argument_may_raise;
                        if !can_continue {
                            return (may_raise, false);
                        }
                    }
                }
                (may_raise, false)
            }
            Node::LocalVariableReadNode { .. }
            | Node::SelfNode { .. }
            | Node::NilNode { .. }
            | Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::RationalNode { .. }
            | Node::ImaginaryNode { .. }
            | Node::StringNode { .. }
            | Node::SymbolNode { .. } => (false, true),
            Node::LocalVariableWriteNode { .. } => {
                let write = node
                    .as_local_variable_write_node()
                    .expect("must be LocalVariableWriteNode");
                Self::node_may_raise_without_block(
                    &write.value(),
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                )
            }
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parentheses| parentheses.body())
                .map(|body| {
                    Self::node_may_raise_without_block(
                        &body,
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    )
                })
                .unwrap_or((false, true)),
            Node::BreakNode { .. }
            | Node::NextNode { .. }
            | Node::RedoNode { .. }
            | Node::RetryNode { .. } => (false, false),
            Node::ElseNode { .. } => node
                .as_else_node()
                .and_then(|else_node| else_node.statements())
                .map(|statements| {
                    Self::node_may_raise_without_block(
                        &statements.as_node(),
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    )
                })
                .unwrap_or((false, true)),
            _ => (true, true),
        }
    }

    fn block_availability_condition(
        node: &Node<'_>,
        block_param_name: Option<&str>,
        trust_block_given_guard: bool,
        trust_block_param_guard: bool,
    ) -> Option<bool> {
        if trust_block_param_guard
            && block_param_name.is_some_and(|name| {
                node.as_local_variable_read_node()
                    .is_some_and(|read| read.name().as_slice() == name.as_bytes())
            })
        {
            return Some(true);
        }
        let call = node.as_call_node()?;
        if trust_block_given_guard
            && call.name().as_slice() == b"block_given?"
            && call.receiver().is_none()
        {
            Some(true)
        } else if call.name().as_slice() == b"!" {
            call.receiver()
                .and_then(|receiver| {
                    Self::block_availability_condition(
                        &receiver,
                        block_param_name,
                        trust_block_given_guard,
                        trust_block_param_guard,
                    )
                })
                .map(|has_block| !has_block)
        } else {
            None
        }
    }

    fn node_establishes_block_guard(
        node: &Node<'_>,
        trust_block_given_guard: bool,
        block_param_name: Option<&str>,
        trust_block_param_guard: bool,
    ) -> bool {
        match node {
            Node::UnlessNode { .. } => {
                let unless_node = node.as_unless_node().expect("must be UnlessNode");
                Self::block_availability_condition(
                    &unless_node.predicate(),
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                ) == Some(true)
                    && unless_node.else_clause().is_none()
                    && unless_node.statements().is_some_and(|statements| {
                        let mut body = statements.body().iter();
                        body.next()
                            .is_some_and(|statement| matches!(statement, Node::ReturnNode { .. }))
                            && body.next().is_none()
                    })
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().expect("must be IfNode");
                Self::block_availability_condition(
                    &if_node.predicate(),
                    block_param_name,
                    trust_block_given_guard,
                    trust_block_param_guard,
                ) == Some(false)
                    && if_node.subsequent().is_none()
                    && if_node.statements().is_some_and(|statements| {
                        let mut body = statements.body().iter();
                        body.next()
                            .is_some_and(|statement| matches!(statement, Node::ReturnNode { .. }))
                            && body.next().is_none()
                    })
            }
            _ => false,
        }
    }
}
