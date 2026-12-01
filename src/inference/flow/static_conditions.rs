//! Conditions whose outcome is known statically.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn node_truthiness(ty: &Type) -> Option<bool> {
        match ty {
            Type::Nil | Type::False => Some(false),
            Type::True
            | Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::LiteralString(_)
            | Type::LiteralSymbol(_)
            | Type::Integer
            | Type::Float
            | Type::String
            | Type::Symbol
            | Type::Array(_)
            | Type::Hash(_, _)
            | Type::Record(_)
            | Type::Tuple(_)
            | Type::Class(_)
            | Type::Generic { .. }
            | Type::Singleton(_)
            | Type::Proc { .. } => Some(true),
            Type::Union(parts) => {
                let mut truthiness = parts.iter().map(Self::node_truthiness);
                let first = truthiness.next()??;
                truthiness.all(|part| part == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn syntactic_node_truthiness(node: &Node<'_>) -> Option<bool> {
        match node {
            Node::FalseNode { .. } | Node::NilNode { .. } => Some(false),
            Node::TrueNode { .. }
            | Node::FloatNode { .. }
            | Node::ImaginaryNode { .. }
            | Node::IntegerNode { .. }
            | Node::RationalNode { .. }
            | Node::StringNode { .. }
            | Node::SymbolNode { .. } => Some(true),
            Node::ParenthesesNode { .. } => {
                let body = node.as_parentheses_node()?.body()?;
                Self::syntactic_node_truthiness(&body)
            }
            Node::StatementsNode { .. } => {
                let mut statements = node.as_statements_node()?.body().iter();
                let statement = statements.next()?;
                if statements.next().is_some() {
                    return None;
                }
                Self::syntactic_node_truthiness(&statement)
            }
            Node::AndNode { .. } => {
                let and_node = node.as_and_node()?;
                match Self::syntactic_node_truthiness(&and_node.left())? {
                    true => Self::syntactic_node_truthiness(&and_node.right()),
                    false => Some(false),
                }
            }
            Node::OrNode { .. } => {
                let or_node = node.as_or_node()?;
                match Self::syntactic_node_truthiness(&or_node.left())? {
                    true => Some(true),
                    false => Self::syntactic_node_truthiness(&or_node.right()),
                }
            }
            _ => None,
        }
    }

    fn inferred_dispatch_return_type(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Option<Type> {
        if let Type::Union(parts) = receiver_type {
            let returns = parts
                .iter()
                .map(|part| {
                    self.inferred_dispatch_return_type(part, method_name, method_is_singleton)
                })
                .collect::<Option<Vec<_>>>()?;
            return Some(Type::from_type_vec_preserve_untyped(returns));
        }

        let class_name = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&class_name);
        let (owner, is_singleton) = self
            .registry
            .resolve_method_call_owners(&class_name, method_name, method_is_singleton)
            .into_iter()
            .next()?;
        self.ensure_class_available(&owner);
        let method = self
            .registry
            .lookup_method_def(&owner, method_name, is_singleton)?;
        if method.origin.is_rbs_file_source()
            || method.rbs_method_types.len() > 1
            || !method.extra_overloads.is_empty()
        {
            return None;
        }
        let return_type = method.raw_return_type.clone();
        Some(self.resolve_receiver_method_refs(&return_type))
    }

    fn is_static_dispatch_receiver(node: &Node<'_>) -> bool {
        match node {
            Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::NilNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::StringNode { .. }
            | Node::SymbolNode { .. }
            | Node::ConstantReadNode { .. }
            | Node::ConstantPathNode { .. }
            | Node::LocalVariableReadNode { .. }
            | Node::SelfNode { .. } => true,
            Node::ArrayNode { .. } => node
                .as_array_node()
                .is_some_and(|array| array.elements().is_empty()),
            Node::HashNode { .. } => node
                .as_hash_node()
                .is_some_and(|hash| hash.elements().is_empty()),
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parentheses| parentheses.body())
                .is_some_and(|body| Self::is_static_dispatch_receiver(&body)),
            _ => false,
        }
    }

    fn inferred_dispatch_return_type_for_call(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        if !matches!(method_name.as_ref(), "!" | "===" | "empty?") || call.block().is_some() {
            return None;
        }
        let receiver = call.receiver();
        let receiver_type = if let Some(receiver) = receiver.as_ref() {
            self.static_dispatch_receiver_type(class_name, receiver, parse_result, scope)?
        } else {
            scope.current_self_type(class_name)
        };
        let method_is_singleton = receiver
            .as_ref()
            .map_or(scope.singleton_dispatch, |receiver| {
                Self::receiver_is_singleton_dispatch(receiver, scope.singleton_dispatch)
            });
        self.inferred_dispatch_return_type(&receiver_type, &method_name, method_is_singleton)
    }

    fn static_dispatch_receiver_type(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if Self::is_static_dispatch_receiver(receiver) {
            let receiver_scope = scope.fork_for_branch();
            return Some(self.infer_node_type(class_name, receiver, parse_result, &receiver_scope));
        }
        let call = receiver.as_call_node()?;
        if call.name().as_slice() != b"!"
            || call.block().is_some()
            || call
                .arguments()
                .is_some_and(|arguments| !arguments.arguments().is_empty())
        {
            return None;
        }
        self.inferred_dispatch_return_type_for_call(class_name, &call, parse_result, scope)
    }

    /// `syntactic_node_truthiness`, plus `!literal` unless the program redefines `!` for it.
    pub(in crate::inference) fn literal_condition_truthiness(
        &self,
        node: &Node<'_>,
    ) -> Option<bool> {
        if let Some(truthiness) = Self::syntactic_node_truthiness(node) {
            return Some(truthiness);
        }
        let call = node.as_call_node()?;
        if call.name().as_slice() != b"!" || call.arguments().is_some() {
            return None;
        }
        let receiver = call.receiver()?;
        let truthiness = Self::syntactic_node_truthiness(&receiver)?;
        let receiver_class =
            self.type_to_class_name(&Self::literal_singleton_type_from_node(&receiver)?)?;
        (!self
            .registry
            .method_call_has_user_source_definition(&receiver_class, "!", false))
        .then_some(!truthiness)
    }

    pub(crate) fn branch_truthiness(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        inferred_type: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<bool> {
        if let Some(truthiness) = Self::syntactic_node_truthiness(node) {
            return Some(truthiness);
        }
        if let Some(truthiness) =
            self.static_regexp_match_truthiness(node, inferred_type, parse_result)
        {
            return Some(truthiness);
        }
        if let Some(read) = node.as_instance_variable_read_node() {
            let name = String::from_utf8_lossy(read.name().as_slice());
            if !scope.self_facts.contains_key(name.as_ref())
                && self.ivar_written_in_another_method(class_name, scope, name.as_ref())
            {
                return None;
            }
        }
        let Some(call) = node.as_call_node() else {
            return Self::node_truthiness(inferred_type);
        };
        if let Some(truthiness) = self.literal_condition_truthiness(node) {
            return Some(truthiness);
        }
        let method_name = String::from_utf8_lossy(call.name().as_slice());
        if method_name == "[]"
            && call.block().is_none()
            && call.arguments().is_some_and(|arguments| {
                let mut arguments = arguments.arguments().iter();
                arguments.next().is_some() && arguments.next().is_none()
            })
            && let Some(receiver) = call.receiver()
            && let Some(receiver_type) =
                self.static_dispatch_receiver_type(class_name, &receiver, parse_result, scope)
            && matches!(receiver_type, Type::Record(_))
            && !self.static_collection_has_source_method_override(&receiver_type, "[]", scope)
        {
            return Self::node_truthiness(inferred_type);
        }
        let is_static_collection_predicate = matches!(
            method_name.as_ref(),
            "include?" | "member?" | "key?" | "has_key?" | "value?" | "has_value?"
        );
        if matches!(inferred_type, Type::True | Type::False)
            && is_static_collection_predicate
            && call.block().is_none()
            && call.arguments().is_some_and(|arguments| {
                let mut arguments = arguments.arguments().iter();
                arguments.next().is_some() && arguments.next().is_none()
            })
            && let Some(receiver) = call.receiver()
            && let Some(receiver_type) =
                self.static_dispatch_receiver_type(class_name, &receiver, parse_result, scope)
            && Self::static_collection_predicate_matches_receiver(&receiver_type, &method_name)
            && !self.static_collection_has_source_method_override(
                &receiver_type,
                &method_name,
                scope,
            )
        {
            return Self::node_truthiness(inferred_type);
        }
        let is_empty_query = call.name().as_slice() == b"empty?"
            && call.block().is_none()
            && call
                .arguments()
                .is_none_or(|arguments| arguments.arguments().is_empty());
        let dispatch_return =
            self.inferred_dispatch_return_type_for_call(class_name, &call, parse_result, scope);
        if let Some(truthiness) = dispatch_return.as_ref().and_then(Self::node_truthiness) {
            return Some(truthiness);
        }
        if is_empty_query {
            return match inferred_type {
                Type::True => Some(true),
                Type::False => Some(false),
                _ => None,
            };
        }
        None
    }

    fn static_collection_predicate_matches_receiver(
        receiver_type: &Type,
        method_name: &str,
    ) -> bool {
        match receiver_type {
            Type::Tuple(_) => matches!(method_name, "include?" | "member?"),
            Type::Record(_) => matches!(
                method_name,
                "key?" | "has_key?" | "include?" | "member?" | "value?" | "has_value?"
            ),
            Type::Union(parts) => {
                !parts.is_empty()
                    && parts.iter().all(|part| {
                        Self::static_collection_predicate_matches_receiver(part, method_name)
                    })
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn ivar_written_in_another_method(
        &self,
        class_name: &str,
        scope: &Scope,
        ivar_name: &str,
    ) -> bool {
        self.class_instance_ivar_writes
            .get(class_name)
            .is_some_and(|writes_by_method| {
                writes_by_method.iter().any(|(method, names)| {
                    method != "initialize"
                        && scope.method_name.as_deref() != Some(method.as_str())
                        && names.contains(ivar_name)
                })
            })
    }

    pub(crate) fn static_collection_has_source_method_override(
        &self,
        receiver_type: &Type,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        match receiver_type {
            Type::Tuple(_) => self.type_has_source_instance_method_override(
                &Type::Class("Array".into()),
                method_name,
                scope,
            ),
            Type::Record(_) => self.type_has_source_instance_method_override(
                &Type::Class("Hash".into()),
                method_name,
                scope,
            ),
            Type::Union(parts) => parts.iter().any(|part| {
                self.static_collection_has_source_method_override(part, method_name, scope)
            }),
            _ => false,
        }
    }

    fn static_regexp_match_truthiness(
        &mut self,
        node: &Node<'_>,
        inferred_type: &Type,
        parse_result: &ParseResult<'_>,
    ) -> Option<bool> {
        let call = if let Some(match_node) = node.as_match_write_node() {
            match_node.call()
        } else {
            node.as_call_node()?
        };
        if call.name().as_slice() != b"=~" || call.block().is_some() || call.is_safe_navigation() {
            return None;
        }
        let receiver = call.receiver()?;
        let mut arguments = call.arguments()?.arguments().iter();
        let argument = arguments.next()?;
        if arguments.next().is_some() {
            return None;
        }
        let (regex_node, string_node, receiver_class) = match (&receiver, &argument) {
            (Node::RegularExpressionNode { .. }, Node::StringNode { .. }) => {
                (&receiver, &argument, "Regexp")
            }
            (Node::StringNode { .. }, Node::RegularExpressionNode { .. }) => {
                (&argument, &receiver, "String")
            }
            _ => return None,
        };
        let source = parse_result
            .source()
            .get(regex_node.location().start_offset()..regex_node.location().end_offset())?;
        if !source.starts_with(b"/") || !source.ends_with(b"/") {
            return None;
        }
        let regex = regex_node.as_regular_expression_node()?;
        let pattern = Self::static_regexp_literal_pattern(regex.unescaped())?;
        let string = string_node.as_string_node()?;
        let pattern = if pattern.iter().all(u8::is_ascii) {
            match std::str::from_utf8(pattern) {
                Ok(pattern) => pattern,
                Err(_) => return None,
            }
        } else {
            return None;
        };
        let string = if string.unescaped().iter().all(u8::is_ascii) {
            match std::str::from_utf8(string.unescaped()) {
                Ok(string) => string,
                Err(_) => return None,
            }
        } else {
            return None;
        };
        if self
            .refinement_methods
            .get(receiver_class)
            .is_some_and(|methods| methods.contains_key("=~"))
            && self
                .active_refinement_set_at(call.location().start_offset())
                .contains(receiver_class)
        {
            return Self::node_truthiness(inferred_type);
        }
        let standard = self.uses_standard_regexp_match_operator(receiver_class);
        standard.then(|| string.contains(pattern))
    }

    fn uses_standard_regexp_match_operator(&mut self, receiver_class: &str) -> bool {
        self.ensure_class_available(receiver_class);
        let Some((owner, is_singleton)) = self
            .registry
            .resolve_method_call_owners(receiver_class, "=~", false)
            .into_iter()
            .next()
        else {
            return false;
        };
        if owner != receiver_class || is_singleton {
            return false;
        }
        self.ensure_class_available(&owner);
        self.registry
            .lookup_method_def(&owner, "=~", false)
            .is_some_and(|method| method.origin.is_rbs_file_source())
    }

    fn static_regexp_literal_pattern(pattern: &[u8]) -> Option<&[u8]> {
        let literal = if let Some(capture) = pattern.strip_prefix(b"(?<") {
            let name_end = capture.iter().position(|byte| *byte == b'>')?;
            let name = capture.get(..name_end)?;
            let mut name_bytes = name.iter();
            let first = name_bytes.next()?;
            if !first.is_ascii_alphabetic() && *first != b'_' {
                return None;
            }
            if !name_bytes.all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') {
                return None;
            }
            capture
                .get(name_end..)?
                .strip_prefix(b">")?
                .strip_suffix(b")")?
        } else {
            pattern
        };
        if literal.iter().any(|byte| {
            !byte.is_ascii()
                || matches!(
                    *byte,
                    b'\\'
                        | b'.'
                        | b'^'
                        | b'$'
                        | b'*'
                        | b'+'
                        | b'?'
                        | b'{'
                        | b'}'
                        | b'['
                        | b']'
                        | b'('
                        | b')'
                        | b'|'
                        | b'#'
                )
        }) {
            return None;
        }
        Some(literal)
    }

    fn is_static_case_expression(node: &Node<'_>) -> bool {
        match node {
            Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::NilNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::RationalNode { .. }
            | Node::StringNode { .. }
            | Node::InterpolatedStringNode { .. }
            | Node::SymbolNode { .. }
            | Node::InterpolatedSymbolNode { .. }
            | Node::RegularExpressionNode { .. }
            | Node::InterpolatedRegularExpressionNode { .. }
            | Node::ConstantReadNode { .. }
            | Node::ConstantPathNode { .. }
            | Node::LocalVariableReadNode { .. }
            | Node::RangeNode { .. }
            | Node::AndNode { .. }
            | Node::OrNode { .. }
            | Node::IfNode { .. }
            | Node::UnlessNode { .. } => true,
            Node::ParenthesesNode { .. } => node
                .as_parentheses_node()
                .and_then(|parentheses| parentheses.body())
                .is_some_and(|body| Self::is_static_case_expression(&body)),
            Node::CallNode { .. } => node.as_call_node().is_some_and(|call| {
                let name = call.name().as_slice();
                (name == b"!" || name == b"===" || name == b"empty?") && call.block().is_none()
            }),
            Node::StatementsNode { .. } => node
                .as_statements_node()
                .and_then(|statements| statements.body().iter().last())
                .is_some_and(|last| Self::is_static_case_expression(&last)),
            _ => false,
        }
    }

    pub(in crate::inference) fn static_case_expression_type(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if !Self::is_static_case_expression(node) {
            return None;
        }
        if let Node::UnlessNode { .. } = node {
            let unless_node = node.as_unless_node()?;
            let predicate = unless_node.predicate();
            let condition_scope = scope.fork_for_branch();
            let predicate_type =
                self.infer_node_type(class_name, &predicate, parse_result, &condition_scope);
            let truthiness = self.branch_truthiness(
                class_name,
                &predicate,
                &predicate_type,
                parse_result,
                &condition_scope,
            )?;
            let mut branch_scope = scope.fork_for_branch();
            let branch_type = if truthiness {
                unless_node
                    .else_clause()
                    .and_then(|else_clause| else_clause.statements())
                    .map(|statements| {
                        self.infer_statements_return_type(
                            class_name,
                            &statements,
                            parse_result,
                            &mut branch_scope,
                        )
                    })
                    .unwrap_or(Type::Nil)
            } else {
                unless_node
                    .statements()
                    .map(|statements| {
                        self.infer_statements_return_type(
                            class_name,
                            &statements,
                            parse_result,
                            &mut branch_scope,
                        )
                    })
                    .unwrap_or(Type::Nil)
            };
            return Some(self.resolve_receiver_method_refs(&branch_type));
        }
        let probe_scope = scope.fork_for_branch();
        let inferred_type = self.infer_node_type(class_name, node, parse_result, &probe_scope);
        let resolved_type = if let Some(call) = node.as_call_node() {
            self.inferred_dispatch_return_type_for_call(class_name, &call, parse_result, scope)
                .unwrap_or(inferred_type)
        } else {
            inferred_type
        };
        Some(self.resolve_receiver_method_refs(&resolved_type))
    }

    fn is_literal_numeric_type(ty: &Type) -> bool {
        match ty {
            Type::LiteralInteger(_) | Type::LiteralFloat(_) => true,
            Type::Union(parts) => {
                !parts.is_empty() && parts.iter().all(Self::is_literal_numeric_type)
            }
            _ => false,
        }
    }

    fn literal_float_value(value: &str) -> Option<f64> {
        let value = value.parse::<f64>().ok()?;
        value.is_finite().then_some(value)
    }

    fn literal_float_equality(left: &str, right: &str) -> Option<bool> {
        let left = Self::literal_float_value(left)?;
        let right = Self::literal_float_value(right)?;
        left.partial_cmp(&right).map(|ordering| ordering.is_eq())
    }

    fn literal_integer_float_equality(integer: i64, float: &str) -> Option<bool> {
        const MAX_EXACT_INTEGER: i64 = 9_007_199_254_740_992;
        const MAX_EXACT_FLOAT: f64 = 9_007_199_254_740_992.0;

        if !(-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&integer) {
            return None;
        }
        let float = Self::literal_float_value(float)?;
        if float.abs().partial_cmp(&MAX_EXACT_FLOAT) == Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let truncated = float.trunc();
        if float.partial_cmp(&truncated) != Some(std::cmp::Ordering::Equal) {
            return Some(false);
        }
        let float_integer = truncated.to_string().parse::<i64>().ok()?;
        Some(integer == float_integer)
    }

    pub(in crate::inference) fn is_numeric_value_type(ty: &Type) -> bool {
        match ty {
            Type::Integer | Type::Float | Type::LiteralInteger(_) | Type::LiteralFloat(_) => true,
            Type::Class(name) => matches!(name.as_str(), "Rational" | "Complex"),
            _ => false,
        }
    }

    /// `None` means the static types allow both outcomes.
    pub(in crate::inference) fn numeric_value_equality(left: &Type, right: &Type) -> Option<bool> {
        match (left, right) {
            (Type::LiteralInteger(left), Type::LiteralInteger(right)) => Some(left == right),
            (Type::LiteralFloat(left), Type::LiteralFloat(right)) => {
                Self::literal_float_equality(left, right)
            }
            (Type::LiteralInteger(integer), Type::LiteralFloat(float))
            | (Type::LiteralFloat(float), Type::LiteralInteger(integer)) => {
                Self::literal_integer_float_equality(*integer, float)
            }
            (Type::Integer, Type::LiteralFloat(float))
            | (Type::LiteralFloat(float), Type::Integer) => {
                let float = Self::literal_float_value(float)?;
                (float.fract() != 0.0).then_some(false)
            }
            _ => None,
        }
    }

    fn static_literal_equality_result(
        &self,
        target_type: &Type,
        subject_type: &Type,
        target_class: &str,
    ) -> Option<bool> {
        if let Type::Union(parts) = subject_type {
            let mut result = None;
            for part in parts {
                let part_result =
                    self.static_literal_equality_result(target_type, part, target_class)?;
                if result.is_some_and(|existing| existing != part_result) {
                    return None;
                }
                result = Some(part_result);
            }
            return result;
        }

        let subject_class = self.type_to_class_name(subject_type)?;
        let both_numeric = matches!(target_class, "Integer" | "Float" | "Rational" | "Complex")
            && matches!(
                subject_class.as_str(),
                "Integer" | "Float" | "Rational" | "Complex"
            );
        if target_class != subject_class && !both_numeric {
            return Some(false);
        }

        match (target_type, subject_type) {
            (Type::LiteralInteger(target), Type::LiteralInteger(subject)) => {
                Some(target == subject)
            }
            (Type::LiteralFloat(target), Type::LiteralFloat(subject)) => {
                Self::literal_float_equality(target, subject)
            }
            (Type::LiteralInteger(target), Type::LiteralFloat(subject)) => {
                Self::literal_integer_float_equality(*target, subject)
            }
            (Type::LiteralFloat(target), Type::LiteralInteger(subject)) => {
                Self::literal_integer_float_equality(*subject, target)
            }
            (Type::LiteralString(target), Type::LiteralString(subject)) => Some(target == subject),
            (Type::LiteralSymbol(target), Type::LiteralSymbol(subject)) => Some(target == subject),
            (Type::True, Type::True) | (Type::False, Type::False) | (Type::Nil, Type::Nil) => {
                Some(true)
            }
            (Type::True, Type::False)
            | (Type::False, Type::True)
            | (Type::True | Type::False | Type::Nil, Type::LiteralInteger(_))
            | (Type::True | Type::False | Type::Nil, Type::LiteralFloat(_))
            | (Type::True | Type::False | Type::Nil, Type::LiteralString(_))
            | (Type::True | Type::False | Type::Nil, Type::LiteralSymbol(_))
            | (Type::LiteralInteger(_), Type::True | Type::False | Type::Nil)
            | (Type::LiteralFloat(_), Type::True | Type::False | Type::Nil)
            | (Type::LiteralString(_), Type::True | Type::False | Type::Nil)
            | (Type::LiteralSymbol(_), Type::True | Type::False | Type::Nil) => Some(false),
            _ => None,
        }
    }

    fn uses_standard_literal_value_equality_for_dispatch(&mut self, class_name: &str) -> bool {
        if self.uses_standard_literal_value_equality(class_name) {
            return true;
        }
        if !matches!(class_name, "TrueClass" | "FalseClass" | "NilClass") {
            return false;
        }

        self.ensure_class_available(class_name);
        for method_name in ["===", "=="] {
            let Some((owner, is_singleton)) = self
                .registry
                .resolve_method_call_owners(class_name, method_name, false)
                .into_iter()
                .next()
            else {
                return false;
            };
            if is_singleton
                || !matches!(
                    owner.as_str(),
                    "TrueClass" | "FalseClass" | "NilClass" | "Object" | "Kernel" | "BasicObject"
                )
            {
                return false;
            }
            self.ensure_class_available(&owner);
            if self
                .registry
                .lookup_method_def(&owner, method_name, false)
                .is_none_or(|method| !method.origin.is_rbs_file_source())
            {
                return false;
            }
        }
        true
    }

    fn numeric_literal_narrowing_is_safe(&self, subject_type: &Type, target_class: &str) -> bool {
        match subject_type {
            Type::Union(parts) => parts
                .iter()
                .all(|part| self.numeric_literal_narrowing_is_safe(part, target_class)),
            Type::Integer | Type::LiteralInteger(_) => target_class == "Integer",
            Type::Float | Type::LiteralFloat(_) => target_class == "Float",
            Type::String
            | Type::LiteralString(_)
            | Type::Symbol
            | Type::LiteralSymbol(_)
            | Type::Bool
            | Type::True
            | Type::False
            | Type::Nil
            | Type::Array(_)
            | Type::Hash(_, _)
            | Type::Record(_)
            | Type::Tuple(_) => true,
            _ => false,
        }
    }

    pub(in crate::inference) fn static_case_equality_result(
        &mut self,
        target_type: &Type,
        subject_type: Option<&Type>,
    ) -> (Option<bool>, bool) {
        if let Type::Union(parts) = target_type {
            let mut result = None;
            let mut safe_to_narrow = true;
            for part in parts {
                let (part_result, part_safe_to_narrow) =
                    self.static_case_equality_result(part, subject_type);
                safe_to_narrow &= part_safe_to_narrow;
                let Some(part_result) = part_result else {
                    return (None, false);
                };
                if result.is_some_and(|existing| existing != part_result) {
                    return (None, false);
                }
                result = Some(part_result);
            }
            return (result, safe_to_narrow);
        }

        let Some(target_class) = self.type_to_class_name(target_type) else {
            return (None, false);
        };
        let target_is_singleton = matches!(target_type, Type::Singleton(_));
        self.ensure_class_available(&target_class);
        let Some((owner, owner_is_singleton)) = self
            .registry
            .resolve_method_call_owners(&target_class, "===", target_is_singleton)
            .into_iter()
            .next()
        else {
            return (None, false);
        };
        self.ensure_class_available(&owner);
        let method_is_rbs = self
            .registry
            .lookup_method_def(&owner, "===", owner_is_singleton)
            .is_some_and(|method| method.origin.is_rbs_file_source());

        if target_is_singleton && owner == "Module" && !method_is_rbs {
            return (None, false);
        }

        if let Some(return_type) =
            self.inferred_dispatch_return_type(target_type, "===", target_is_singleton)
            && let Some(result) = Self::node_truthiness(&return_type)
        {
            return (Some(result), false);
        }

        let standard_class_equality = target_is_singleton
            && method_is_rbs
            && self.uses_standard_class_case_equality(&target_class);
        let standard_numeric_target = !target_is_singleton
            && matches!(
                target_class.as_str(),
                "Integer" | "Float" | "Rational" | "Complex"
            );
        let has_numeric_case_equality_override =
            standard_numeric_target && self.has_user_numeric_case_equality_override();
        let standard_literal_equality = !target_is_singleton
            && method_is_rbs
            && !has_numeric_case_equality_override
            && self.uses_standard_literal_value_equality_for_dispatch(&target_class);
        let standard_type_equality = !target_is_singleton
            && !standard_numeric_target
            && method_is_rbs
            && matches!(owner.as_str(), "Object" | "Kernel" | "BasicObject");
        let standard_regexp = !target_is_singleton
            && method_is_rbs
            && owner == target_class
            && target_class == "Regexp";
        let standard_numeric_literal_equality =
            standard_literal_equality && standard_numeric_target;
        let numeric_literal_equality_is_resolvable = standard_numeric_literal_equality
            && Self::is_literal_numeric_type(target_type)
            && subject_type.is_some_and(Self::is_literal_numeric_type);
        let numeric_narrowing_safe = subject_type.is_some_and(|subject_type| {
            Self::is_closed_case_subject_type(subject_type)
                && self.numeric_literal_narrowing_is_safe(subject_type, &target_class)
        });
        let standard_literal_narrowing = standard_literal_equality
            && (!standard_numeric_literal_equality || numeric_narrowing_safe);
        let safe_to_narrow = standard_class_equality
            || standard_literal_narrowing
            || (standard_type_equality && !standard_numeric_target)
            || standard_regexp;
        if !safe_to_narrow && !numeric_literal_equality_is_resolvable {
            return (None, false);
        }

        if standard_class_equality || standard_type_equality {
            let Some(subject_type) = subject_type else {
                return (None, true);
            };
            if !Self::is_closed_case_subject_type(subject_type) {
                return (None, true);
            }
            let target = CaseWhenClassTarget {
                name: target_class,
                exact: true,
            };
            return match self.analyze_case_class_when(subject_type, &[target]) {
                Some((Type::Bot, _)) => (Some(false), true),
                Some((_, Type::Bot)) => (Some(true), true),
                _ => (None, true),
            };
        }

        if standard_regexp {
            return (None, true);
        }

        let result = subject_type.and_then(|subject_type| {
            self.static_literal_equality_result(target_type, subject_type, &target_class)
        });
        (result, safe_to_narrow)
    }

    fn static_integer_range_match(
        &self,
        condition: &Node<'_>,
        subject_type: Option<&Type>,
    ) -> Option<bool> {
        let range = condition.as_range_node()?;
        let Some(Type::LiteralInteger(subject)) = subject_type else {
            return None;
        };
        let bound = |node: Option<Node<'_>>| -> Option<Option<i64>> {
            let Some(node) = node else {
                return Some(None);
            };
            match Self::literal_singleton_type_from_node(&node)? {
                Type::LiteralInteger(value) => Some(Some(value)),
                _ => None,
            }
        };
        let low = bound(range.left())?;
        let high = bound(range.right())?;
        if self.has_user_numeric_case_equality_override()
            || self
                .registry
                .method_call_has_user_source_definition("Range", "===", false)
        {
            return None;
        }
        Some(
            low.is_none_or(|low| low <= *subject)
                && high.is_none_or(|high| {
                    if range.is_exclude_end() {
                        *subject < high
                    } else {
                        *subject <= high
                    }
                }),
        )
    }

    pub(in crate::inference) fn static_case_when_result(
        &mut self,
        class_name: &str,
        has_predicate: bool,
        subject_type: Option<&Type>,
        when_node: &ruby_prism::WhenNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Option<bool>, bool) {
        let mut saw_condition = false;
        let mut all_false = true;
        let mut safe_to_narrow = has_predicate;
        for condition in when_node.conditions().iter() {
            saw_condition = true;
            let result = if has_predicate
                && let Some(result) = self.static_integer_range_match(&condition, subject_type)
            {
                safe_to_narrow = false;
                Some(result)
            } else if has_predicate
                && condition.as_range_node().is_some()
                && !self
                    .registry
                    .method_call_has_user_source_definition("Range", "===", false)
            {
                // `Range#===` tests cover, not equality with the range value.
                all_false = false;
                safe_to_narrow = false;
                continue;
            } else if has_predicate {
                let Some(target_type) =
                    self.static_case_expression_type(class_name, &condition, parse_result, scope)
                else {
                    all_false = false;
                    safe_to_narrow = false;
                    continue;
                };
                let (result, safe) = self.static_case_equality_result(&target_type, subject_type);
                safe_to_narrow &= safe;
                let inexact_class = Self::type_has_singleton_part(&target_type)
                    && !Self::case_operand_names_class(&condition, &target_type);
                result.filter(|&matched| !matched || !inexact_class)
            } else {
                safe_to_narrow = false;
                Self::syntactic_node_truthiness(&condition).or_else(|| {
                    self.static_case_expression_type(class_name, &condition, parse_result, scope)
                        .as_ref()
                        .and_then(Self::node_truthiness)
                })
            };

            match result {
                Some(true) => return (Some(true), safe_to_narrow),
                Some(false) => {}
                None => all_false = false,
            }
        }
        if saw_condition && all_false {
            (Some(false), safe_to_narrow)
        } else {
            (None, safe_to_narrow)
        }
    }
}
