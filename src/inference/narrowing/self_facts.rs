//! Facts about `self` readers and their invalidation.

use crate::inference::*;

/// Whether some fact is keyed by a reader on the local `name` (`name.reader`).
fn has_local_reader_fact(name: &[u8], fact_keys: &HashMap<String, Type>) -> bool {
    let prefix = format!("{}.", String::from_utf8_lossy(name));
    fact_keys.keys().any(|key| key.starts_with(&prefix))
}

/// The only statement of `(expr)`.
fn single_parenthesized<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
    let body = node.as_parentheses_node()?.body()?;
    let Some(statements) = body.as_statements_node() else {
        return Some(body);
    };
    let mut statements = statements.body().iter();
    match (statements.next(), statements.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// Any other call on a constant that holds index facts may change what its index reads return.
fn is_const_index_fact_receiver(receiver: &Node<'_>, fact_keys: &HashMap<String, Type>) -> bool {
    if !matches!(
        receiver,
        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
    ) {
        return false;
    }
    let prefix = format!(
        "{}[",
        String::from_utf8_lossy(receiver.location().as_slice())
    );
    fact_keys.keys().any(|key| key.starts_with(&prefix))
}

/// Collects what a statement may do to self facts: its ivar writes, the self calls it makes, and
/// its blocks. Branch and loop bodies are left to their own statements. Re-reading a tracked
/// fact or a pure reader does not invalidate anything.
struct SelfFactInvalidatorScan<'a, 'e> {
    effect: SelfFactEffect,
    engine: &'a InferenceEngine<'e>,
    class_name: &'a str,
    singleton_dispatch: bool,
    fact_keys: &'a HashMap<String, Type>,
}

impl SelfFactInvalidatorScan<'_, '_> {
    fn call_self(&mut self, name: &str) {
        let effect = self
            .engine
            .self_call_effect(self.class_name, self.singleton_dispatch, name);
        self.effect.merge(&effect);
    }
}

struct SelfFactReadScan<'a> {
    found: bool,
    fact_keys: &'a HashMap<String, Type>,
}

impl<'pr> ruby_prism::Visit<'pr> for SelfFactReadScan<'_> {
    fn visit_instance_variable_read_node(
        &mut self,
        node: &ruby_prism::InstanceVariableReadNode<'pr>,
    ) {
        self.found |= self
            .fact_keys
            .contains_key(String::from_utf8_lossy(node.name().as_slice()).as_ref());
    }

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        if node.receiver().is_none() || is_self_reader_call(node) {
            self.found |= self
                .fact_keys
                .contains_key(String::from_utf8_lossy(node.name().as_slice()).as_ref());
        }
        ruby_prism::visit_call_node(self, node);
    }
}

impl<'pr> ruby_prism::Visit<'pr> for SelfFactInvalidatorScan<'_, '_> {
    fn visit_local_variable_write_node(&mut self, node: &ruby_prism::LocalVariableWriteNode<'pr>) {
        if has_local_reader_fact(node.name().as_slice(), self.fact_keys) {
            self.effect = SelfFactEffect::any();
            return;
        }
        ruby_prism::visit_local_variable_write_node(self, node);
    }

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        if self.effect.is_any() {
            return;
        }
        let effect = self.engine.call_self_fact_effect(
            self.class_name,
            self.singleton_dispatch,
            node,
            self.fact_keys,
        );
        self.effect.merge(&effect);
        if self.effect.is_any() {
            return;
        }
        if let Some(receiver) = node.receiver() {
            self.visit(&receiver);
        }
        if let Some(arguments) = node.arguments() {
            self.visit_arguments_node(&arguments);
        }
    }

    fn visit_if_node(&mut self, node: &ruby_prism::IfNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
        if let Some(Node::IfNode { .. }) = node.subsequent()
            && let Some(subsequent) = node.subsequent().and_then(|node| node.as_if_node())
            && !self.effect.is_any()
        {
            self.visit_if_node(&subsequent);
        }
    }

    fn visit_unless_node(&mut self, node: &ruby_prism::UnlessNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
    }

    fn visit_case_node(&mut self, node: &ruby_prism::CaseNode<'pr>) {
        if let Some(predicate) = node.predicate() {
            ruby_prism::Visit::visit(self, &predicate);
        }
        for condition in node.conditions().iter() {
            if let Some(when_node) = condition.as_when_node() {
                for condition in when_node.conditions().iter() {
                    if self.effect.is_any() {
                        return;
                    }
                    ruby_prism::Visit::visit(self, &condition);
                }
            }
        }
    }

    fn visit_while_node(&mut self, node: &ruby_prism::WhileNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
    }

    fn visit_until_node(&mut self, node: &ruby_prism::UntilNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.predicate());
    }

    fn visit_for_node(&mut self, node: &ruby_prism::ForNode<'pr>) {
        ruby_prism::Visit::visit(self, &node.collection());
    }

    fn visit_begin_node(&mut self, _node: &ruby_prism::BeginNode<'pr>) {}

    fn visit_instance_variable_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableWriteNode<'pr>,
    ) {
        self.effect
            .write_ivar(&String::from_utf8_lossy(node.name().as_slice()));
        ruby_prism::visit_instance_variable_write_node(self, node);
    }

    fn visit_instance_variable_operator_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableOperatorWriteNode<'pr>,
    ) {
        self.effect
            .write_ivar(&String::from_utf8_lossy(node.name().as_slice()));
        ruby_prism::visit_instance_variable_operator_write_node(self, node);
    }

    fn visit_instance_variable_or_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableOrWriteNode<'pr>,
    ) {
        self.effect
            .write_ivar(&String::from_utf8_lossy(node.name().as_slice()));
        ruby_prism::visit_instance_variable_or_write_node(self, node);
    }

    fn visit_instance_variable_and_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableAndWriteNode<'pr>,
    ) {
        self.effect
            .write_ivar(&String::from_utf8_lossy(node.name().as_slice()));
        ruby_prism::visit_instance_variable_and_write_node(self, node);
    }

    fn visit_instance_variable_target_node(
        &mut self,
        node: &ruby_prism::InstanceVariableTargetNode<'pr>,
    ) {
        self.effect
            .write_ivar(&String::from_utf8_lossy(node.name().as_slice()));
    }

    fn visit_call_target_node(&mut self, node: &ruby_prism::CallTargetNode<'pr>) {
        if matches!(node.receiver(), Node::SelfNode { .. }) {
            self.call_self(&String::from_utf8_lossy(node.name().as_slice()));
        }
    }

    fn visit_index_target_node(&mut self, node: &ruby_prism::IndexTargetNode<'pr>) {
        if self.effect.is_any() {
            return;
        }
        if matches!(node.receiver(), Node::SelfNode { .. }) {
            self.call_self("[]=");
        }
        ruby_prism::visit_index_target_node(self, node);
    }
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn statement_self_fact_effect(
        &self,
        class_name: &str,
        singleton_dispatch: bool,
        node: &Node<'_>,
        fact_keys: &HashMap<String, Type>,
    ) -> SelfFactEffect {
        use ruby_prism::Visit;
        let mut scan = SelfFactInvalidatorScan {
            effect: SelfFactEffect::default(),
            engine: self,
            class_name,
            singleton_dispatch,
            fact_keys,
        };
        match node {
            Node::InstanceVariableWriteNode { .. } => {
                let write = node
                    .as_instance_variable_write_node()
                    .expect("must be InstanceVariableWriteNode");
                scan.visit(&write.value());
            }
            Node::InstanceVariableOperatorWriteNode { .. } => {
                let write = node
                    .as_instance_variable_operator_write_node()
                    .expect("must be InstanceVariableOperatorWriteNode");
                scan.visit(&write.value());
            }
            Node::InstanceVariableOrWriteNode { .. } => {
                let write = node
                    .as_instance_variable_or_write_node()
                    .expect("must be InstanceVariableOrWriteNode");
                scan.visit(&write.value());
            }
            Node::InstanceVariableAndWriteNode { .. } => {
                let write = node
                    .as_instance_variable_and_write_node()
                    .expect("must be InstanceVariableAndWriteNode");
                scan.visit(&write.value());
            }
            _ => scan.visit(node),
        }
        scan.effect
    }

    fn statement_invalidates_self_facts(
        &self,
        class_name: &str,
        singleton_dispatch: bool,
        node: &Node<'_>,
        fact_keys: &HashMap<String, Type>,
    ) -> bool {
        self.statement_self_fact_effect(class_name, singleton_dispatch, node, fact_keys)
            .invalidates(fact_keys)
    }

    /// A call on another receiver reaches self only through its block. A self call writes what
    /// its callee writes.
    pub(in crate::inference) fn call_self_fact_effect(
        &self,
        class_name: &str,
        singleton_dispatch: bool,
        call: &ruby_prism::CallNode<'_>,
        fact_keys: &HashMap<String, Type>,
    ) -> SelfFactEffect {
        let name = String::from_utf8_lossy(call.name().as_slice());
        let mut effect = match call.receiver() {
            _ if is_self_reader_call(call)
                && (fact_keys.contains_key(name.as_ref())
                    || self.is_pure_ivar_reader(class_name, singleton_dispatch, &name)) =>
            {
                SelfFactEffect::default()
            }
            None | Some(Node::SelfNode { .. }) => {
                self.self_call_effect(class_name, singleton_dispatch, &name)
            }
            Some(receiver)
                if name != "[]" && is_const_index_fact_receiver(&receiver, fact_keys) =>
            {
                SelfFactEffect::any()
            }
            // Another call on the local may change what its readers return.
            Some(Node::LocalVariableReadNode { .. })
                if call
                    .receiver()
                    .and_then(|receiver| receiver.as_local_variable_read_node())
                    .is_some_and(|local| {
                        has_local_reader_fact(local.name().as_slice(), fact_keys)
                    })
                    && !local_reader_fact_key(&call.as_node())
                        .is_some_and(|key| fact_keys.contains_key(&key)) =>
            {
                SelfFactEffect::any()
            }
            Some(_) => SelfFactEffect::default(),
        };
        if let Some(block) = call.block() {
            if let Some(block) = block.as_block_node() {
                if let Some(body) = block.body() {
                    let writes = SelfWrites::of(&body);
                    effect.merge(&self.self_writes_effect(class_name, singleton_dispatch, &writes));
                }
            } else if !block
                .as_block_argument_node()
                .and_then(|argument| argument.expression())
                .is_some_and(|expression| expression.as_symbol_node().is_some())
            {
                effect = SelfFactEffect::any();
            }
        }
        effect
    }

    /// Whether `node` evaluates left to right without a block or branch that may invalidate self facts.
    pub(in crate::inference) fn expression_has_ordered_operands(
        &self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> bool {
        let ordered =
            |operand: Node<'_>| self.expression_has_ordered_operands(class_name, &operand, scope);
        match node {
            Node::CallNode { .. } => node.as_call_node().is_some_and(|call| {
                call.block().is_none()
                    && call.receiver().is_none_or(ordered)
                    && call
                        .arguments()
                        .is_none_or(|arguments| arguments.arguments().iter().all(ordered))
            }),
            Node::LocalVariableWriteNode { .. } => node
                .as_local_variable_write_node()
                .is_some_and(|write| ordered(write.value())),
            Node::ArrayNode { .. } => node
                .as_array_node()
                .is_some_and(|array| array.elements().iter().all(ordered)),
            Node::ParenthesesNode { .. } if let Some(inner) = single_parenthesized(node) => {
                ordered(inner)
            }
            _ => !self.statement_invalidates_self_facts(
                class_name,
                scope.singleton_dispatch,
                node,
                &scope.self_facts,
            ),
        }
    }

    /// Whether evaluating `node` can invalidate self facts while a later operand still reads them.
    pub(in crate::inference) fn expression_invalidates_before_later_reads(
        &self,
        class_name: &str,
        node: &Node<'_>,
        scope: &Scope,
    ) -> bool {
        let invalidates = |operand: &Node<'_>| {
            self.statement_invalidates_self_facts(
                class_name,
                scope.singleton_dispatch,
                operand,
                &scope.self_facts,
            )
        };
        let operands: Vec<Node<'_>> = match node {
            Node::CallNode { .. } => {
                let Some(call) = node.as_call_node() else {
                    return false;
                };
                call.receiver()
                    .into_iter()
                    .chain(
                        call.arguments()
                            .into_iter()
                            .flat_map(|arguments| arguments.arguments().iter().collect::<Vec<_>>()),
                    )
                    .collect()
            }
            Node::LocalVariableWriteNode { .. } => node
                .as_local_variable_write_node()
                .into_iter()
                .map(|write| write.value())
                .collect(),
            Node::ArrayNode { .. } => node
                .as_array_node()
                .into_iter()
                .flat_map(|array| array.elements().iter().collect::<Vec<_>>())
                .collect(),
            Node::ParenthesesNode { .. } => single_parenthesized(node).into_iter().collect(),
            _ => return false,
        };
        operands.iter().enumerate().any(|(index, operand)| {
            self.expression_invalidates_before_later_reads(class_name, operand, scope)
                || (invalidates(operand)
                    && operands[index + 1..]
                        .iter()
                        .any(|later| Self::node_reads_self_fact(later, &scope.self_facts)))
        })
    }

    fn node_reads_self_fact(node: &Node<'_>, fact_keys: &HashMap<String, Type>) -> bool {
        use ruby_prism::Visit;
        let mut scan = SelfFactReadScan {
            found: false,
            fact_keys,
        };
        scan.visit(node);
        scan.found
    }

    pub(in crate::inference) fn is_pure_ivar_reader(
        &self,
        class_name: &str,
        singleton_dispatch: bool,
        name: &str,
    ) -> bool {
        if singleton_dispatch {
            return false;
        }
        self.registry
            .is_pure_ivar_reader_method(class_name, name, false)
    }

    /// Whether `local.name` calls an attribute reader on every class the local may hold, so
    /// it reads the same value until something changes the local's object.
    pub(in crate::inference) fn is_attribute_reader_call(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        method: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> bool {
        let observations = self.suspend_source_observations();
        let receiver_type = self.infer_node_type(class_name, receiver, parse_result, scope);
        self.resume_source_observations(observations);
        let members = match &receiver_type {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let mut classes = Vec::new();
        for member in &members {
            match member {
                Type::Nil => {}
                Type::Class(name) => classes.push(name.to_string()),
                Type::Generic { base, .. } => classes.push(base.to_string()),
                _ => return false,
            }
        }
        !classes.is_empty()
            && classes.iter().all(|name| {
                self.ensure_class_available(name);
                self.registry
                    .is_pure_ivar_reader_method(name, method, false)
            })
    }

    /// A no-argument self call reads the same value until a statement invalidates self facts.
    pub(in crate::inference) fn self_call_is_narrowable(
        &self,
        class_name: &str,
        singleton_dispatch: bool,
        name: &str,
    ) -> bool {
        !singleton_dispatch
            && self
                .registry
                .lookup_method_def(class_name, name, false)
                .is_none_or(|method| method.param_infos.is_empty())
    }

    /// A fact narrowed from the reader's deferred return (`TruthyProjection(reader)`) narrows
    /// what this call infers instead, which can be more precise than the method's return.
    pub(in crate::inference) fn override_result_with_self_fact(
        scope: &Scope,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        method_name: &str,
        result: Type,
    ) -> Type {
        if scope.self_facts.is_empty() || !is_self_reader_call(call_node) {
            return result;
        }
        let Some(fact) = scope.self_facts.get(method_name) else {
            return result;
        };
        if Self::type_contains_untyped(&result) {
            return fact.clone();
        }
        let reader = Type::MethodReturnRef(Sym::new(class_name), Sym::new(method_name));
        if result == reader {
            return fact.clone();
        }
        Self::narrow_reader_result(fact, &reader, &result).unwrap_or_else(|| fact.clone())
    }

    /// `fact` with `reader` replaced by `result` and its projections applied; `None` when the
    /// fact does not narrow `reader` or leaves nothing.
    fn narrow_reader_result(fact: &Type, reader: &Type, result: &Type) -> Option<Type> {
        match fact {
            _ if fact == reader => Some(result.clone()),
            Type::TruthyProjection(inner) => {
                Type::project_truthy(&Self::narrow_reader_result(inner, reader, result)?)
            }
            Type::FalsyProjection(inner) => {
                Type::project_falsy(&Self::narrow_reader_result(inner, reader, result)?)
            }
            Type::NonNilProjection(inner) => Some(Type::project_non_nil(
                &Self::narrow_reader_result(inner, reader, result)?,
            ))
            .filter(|ty| *ty != Type::Bot),
            Type::Union(parts) if parts.iter().any(|part| Self::narrows_reader(part, reader)) => {
                let narrowed: Vec<Type> = parts
                    .iter()
                    .filter_map(|part| {
                        if Self::narrows_reader(part, reader) {
                            Self::narrow_reader_result(part, reader, result)
                        } else {
                            Some(part.clone())
                        }
                    })
                    .collect();
                (!narrowed.is_empty()).then(|| Type::from_type_vec_preserve_untyped(narrowed))
            }
            _ => None,
        }
    }

    fn narrows_reader(ty: &Type, reader: &Type) -> bool {
        match ty {
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner) => Self::narrows_reader(inner, reader),
            _ => ty == reader,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader() -> Type {
        Type::MethodReturnRef(Sym::new("Helper"), Sym::new("current"))
    }

    #[test]
    fn a_non_nil_guard_on_a_deferred_reader_keeps_the_proof() {
        assert_eq!(
            InferenceEngine::non_nil_subject_type(&reader()),
            Some(Type::NonNilProjection(Box::new(reader())))
        );
        assert_eq!(InferenceEngine::non_nil_subject_type(&Type::Nil), None);
    }

    #[test]
    fn a_reapplied_non_nil_fact_never_brings_nil_back() {
        let fact = InferenceEngine::non_nil_subject_type(&reader()).expect("non-nil fact");
        let record = Type::Class(Sym::new("Appearance"));
        let narrow =
            |result: &Type| InferenceEngine::narrow_reader_result(&fact, &reader(), result);
        assert_eq!(
            narrow(&Type::Union(vec![record.clone(), Type::Nil])),
            Some(record)
        );
        // Nothing is left, so the caller keeps the fact.
        assert_eq!(narrow(&Type::Nil), None);
        let other = Type::MethodReturnRef(Sym::new("Helper"), Sym::new("other"));
        assert_eq!(
            narrow(&Type::Union(vec![Type::Nil, other.clone()])),
            Some(Type::NonNilProjection(Box::new(other)))
        );
    }
}
