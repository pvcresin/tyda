//! Facts from runtime assertions and checks.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    fn infer_runtime_block_return(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let block = call_node.block()?.as_block_node()?;
        let body = block.body()?;
        let mut block_scope = scope.fork_for_branch();
        Some(self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope))
    }

    fn first_fiber_yield_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match node {
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node()?;
                for child in statements.body().iter() {
                    if let Some(ty) =
                        self.first_fiber_yield_type(class_name, &child, parse_result, scope)
                    {
                        return Some(ty);
                    }
                }
                None
            }
            Node::BlockNode { .. } => {
                let block = node.as_block_node()?;
                block.body().and_then(|body| {
                    self.first_fiber_yield_type(class_name, &body, parse_result, scope)
                })
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node()?;
                let method_name = String::from_utf8_lossy(call.name().as_slice());
                if method_name == "yield"
                    && let Some(receiver) = call.receiver()
                    && matches!(
                        receiver,
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                    )
                    && self
                        .resolve_constant_path(&receiver, parse_result)
                        .trim_scope_prefix()
                        == "Fiber"
                {
                    return call
                        .arguments()
                        .and_then(|args| args.arguments().iter().next())
                        .map(|arg| self.infer_node_type(class_name, &arg, parse_result, scope))
                        .or(Some(Type::Nil));
                }
                if let Some(receiver) = call.receiver()
                    && let Some(ty) =
                        self.first_fiber_yield_type(class_name, &receiver, parse_result, scope)
                {
                    return Some(ty);
                }
                if let Some(args) = call.arguments() {
                    for arg in args.arguments().iter() {
                        if let Some(ty) =
                            self.first_fiber_yield_type(class_name, &arg, parse_result, scope)
                        {
                            return Some(ty);
                        }
                    }
                }
                call.block().and_then(|block| {
                    self.first_fiber_yield_type(class_name, &block, parse_result, scope)
                })
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node()?;
                if let Some(statements) = if_node.statements()
                    && let Some(ty) = self.first_fiber_yield_type(
                        class_name,
                        &statements.as_node(),
                        parse_result,
                        scope,
                    )
                {
                    return Some(ty);
                }
                if_node.subsequent().and_then(|subsequent| {
                    self.first_fiber_yield_type(class_name, &subsequent, parse_result, scope)
                })
            }
            Node::BeginNode { .. } => {
                let begin = node.as_begin_node()?;
                begin.statements().and_then(|statements| {
                    self.first_fiber_yield_type(
                        class_name,
                        &statements.as_node(),
                        parse_result,
                        scope,
                    )
                })
            }
            _ => None,
        }
    }

    fn runtime_fact_from_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<RuntimeFact> {
        let receiver = call_node.receiver()?;
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if method_name == "join" {
            return self.runtime_fact_from_value(class_name, &receiver, parse_result, scope);
        }
        if !matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return None;
        }
        let owner = self
            .resolve_constant_path(&receiver, parse_result)
            .trim_scope_prefix()
            .to_string();
        if method_name != "new" {
            return None;
        }
        match owner.as_str() {
            "Thread" => Some(RuntimeFact::Thread {
                value: self
                    .infer_runtime_block_return(class_name, call_node, parse_result, scope)
                    .unwrap_or(Type::Untyped)
                    .widen(),
            }),
            "Fiber" => {
                let first_resume = call_node
                    .block()
                    .and_then(|block| {
                        self.first_fiber_yield_type(class_name, &block, parse_result, scope)
                    })
                    .or_else(|| {
                        self.infer_runtime_block_return(class_name, call_node, parse_result, scope)
                    })
                    .unwrap_or(Type::Untyped);
                Some(RuntimeFact::Fiber { first_resume })
            }
            "Queue" | "Thread::Queue" => Some(RuntimeFact::Queue { element: None }),
            _ => None,
        }
    }

    pub(in crate::inference) fn runtime_fact_from_value(
        &mut self,
        class_name: &str,
        value_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<RuntimeFact> {
        if let Some(call_node) = value_node.as_call_node() {
            return self.runtime_fact_from_call(class_name, &call_node, parse_result, scope);
        }
        let local = value_node.as_local_variable_read_node()?;
        let source = String::from_utf8_lossy(local.name().as_slice()).to_string();
        scope.runtime_fact(&source).cloned()
    }

    pub(in crate::inference) fn runtime_fact_call_result(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        method_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let fact = self.runtime_fact_from_value(class_name, receiver, parse_result, scope)?;
        match (&fact, method_name) {
            (RuntimeFact::Thread { value }, "value") => Some(value.clone()),
            (RuntimeFact::Fiber { first_resume }, "resume") => Some(first_resume.clone()),
            (RuntimeFact::Queue { element }, "pop" | "deq" | "shift") => {
                let element = match element {
                    Some(element) => element.clone(),
                    None => Type::Untyped,
                };
                Some(Self::nilable(element))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn apply_runtime_fact_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(receiver) = call_node.receiver() else {
            return;
        };
        let Some(local) = receiver.as_local_variable_read_node() else {
            return;
        };
        let name = String::from_utf8_lossy(local.name().as_slice()).to_string();
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let Some(RuntimeFact::Queue { element }) = scope.runtime_fact(&name).cloned() else {
            return;
        };
        if !matches!(method_name.as_ref(), "push" | "<<" | "enq") {
            return;
        }
        let Some(arg) = call_node
            .arguments()
            .and_then(|args| args.arguments().iter().next())
        else {
            return;
        };
        let value = self.infer_node_type(class_name, &arg, parse_result, scope);
        let element = match element {
            Some(element) => Some(Type::from_type_vec_preserve_untyped(vec![
                element,
                value.widen(),
            ])),
            None => Some(value.widen()),
        };
        scope.set_runtime_fact(&name, RuntimeFact::Queue { element });
    }

    fn assertion_type_from_node(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<Type> {
        let name = match node {
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => self
                .resolve_constant_path(node, parse_result)
                .trim_scope_prefix()
                .to_string(),
            _ => return None,
        };
        Some(Self::class_name_to_type(&name))
    }

    pub(in crate::inference) fn apply_assertion_narrowing(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let subject;
        let mut narrowed = None;
        let mut remove_nil = false;
        let mut negate_narrowed = None;

        match method_name.as_ref() {
            "assert_instance_of" | "assert_kind_of" => {
                let Some(args) = call_node.arguments() else {
                    return;
                };
                let mut args = args.arguments().iter();
                let Some(type_node) = args.next() else {
                    return;
                };
                let Some(subject_node) = args.next() else {
                    return;
                };
                narrowed = self.assertion_type_from_node(&type_node, parse_result);
                subject = Self::extract_local_var_name_in_scope(&subject_node, scope);
            }
            "refute_nil" | "assert_not_nil" => {
                let Some(subject_node) = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                else {
                    return;
                };
                subject = Self::extract_local_var_name_in_scope(&subject_node, scope);
                remove_nil = true;
            }
            "to" | "not_to" | "to_not" => {
                let Some(expect_call) = call_node
                    .receiver()
                    .and_then(|receiver| receiver.as_call_node())
                else {
                    return;
                };
                let Some(subject_node) = expect_call
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                else {
                    return;
                };
                subject = Self::extract_local_var_name_in_scope(&subject_node, scope);
                let Some(matcher) = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                else {
                    return;
                };
                let Some(matcher) = matcher.as_call_node() else {
                    return;
                };
                let matcher_name = String::from_utf8_lossy(matcher.name().as_slice());
                match matcher_name.as_ref() {
                    "be_a" | "be_an" | "be_kind_of" => {
                        let matcher_type = matcher
                            .arguments()
                            .and_then(|args| args.arguments().iter().next())
                            .and_then(|arg| self.assertion_type_from_node(&arg, parse_result));
                        if method_name == "to" {
                            narrowed = matcher_type;
                        } else {
                            negate_narrowed = matcher_type;
                        }
                    }
                    "be_nil" => {
                        if method_name == "to" {
                            narrowed = Some(Type::Nil);
                        } else {
                            remove_nil = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => return,
        }

        let Some(subject) = subject else {
            return;
        };
        if let Some(narrowed) = narrowed {
            scope.narrow(&subject, narrowed);
        } else if remove_nil && let Some(current) = scope.get(&subject).cloned() {
            scope.narrow(&subject, Self::remove_nil(&current));
        } else if let Some(narrowed) = negate_narrowed
            && let Some(remaining) = self.negate_narrowing(
                class_name,
                scope,
                &NarrowSubject::Local(subject.clone()),
                &narrowed,
            )
        {
            scope.narrow(&subject, remaining);
        }
    }
}
