//! RSpec DSL calls.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn is_rspec_dsl_call(
        call_node: &ruby_prism::CallNode<'_>,
        scope: &Scope,
    ) -> bool {
        if call_node.block().is_none() {
            return false;
        }
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let bare_method = matches!(
            method_name.as_ref(),
            "around"
                | "after"
                | "before"
                | "context"
                | "describe"
                | "example"
                | "feature"
                | "it"
                | "let"
                | "let!"
                | "let_it_be"
                | "shared_context"
                | "shared_examples"
                | "specify"
                | "subject"
                | "subject!"
        );
        if call_node.receiver().is_none() {
            return bare_method
                && (scope.rspec_context
                    || matches!(method_name.as_ref(), "context" | "describe" | "feature"));
        }
        let is_rspec_receiver = call_node
            .receiver()
            .and_then(|receiver| receiver.as_constant_read_node())
            .is_some_and(|receiver| receiver.name().as_slice() == b"RSpec");
        is_rspec_receiver
            && matches!(
                method_name.as_ref(),
                "context" | "describe" | "feature" | "shared_context" | "shared_examples"
            )
    }

    fn set_bounded_dsl_binding(scope: &mut Scope, name: &str, ty: Type) {
        if name.is_empty()
            || (scope.dsl_bindings.len() >= Self::MAX_DSL_BINDINGS
                && !scope.dsl_bindings.contains_key(name))
        {
            return;
        }
        scope.set_dsl_binding(name, ty);
    }

    pub(in crate::inference) fn process_rspec_dsl_call(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> bool {
        if !Self::is_rspec_dsl_call(call_node, scope) {
            return false;
        }
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return true;
        };
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let Some(body) = block.body() else {
            return true;
        };

        let is_let = matches!(method_name.as_ref(), "let" | "let!" | "let_it_be");
        let is_subject = matches!(method_name.as_ref(), "subject" | "subject!");
        if is_let || is_subject {
            let binding_name = if is_subject {
                call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                    .and_then(|arg| Self::extract_symbol_literal_name(&arg))
                    .unwrap_or_else(|| "subject".to_string())
            } else {
                let Some(name) = call_node
                    .arguments()
                    .and_then(|args| args.arguments().iter().next())
                    .and_then(|arg| Self::extract_symbol_literal_name(&arg))
                else {
                    return true;
                };
                name
            };
            let mut value_scope = scope.clone();
            let value_type =
                self.infer_body_return_type(class_name, &body, parse_result, &mut value_scope);
            Self::set_bounded_dsl_binding(scope, &binding_name, value_type.clone());
            if is_subject {
                Self::set_bounded_dsl_binding(scope, "subject", value_type.clone());
                Self::set_bounded_dsl_binding(scope, "is_expected", value_type);
            }
            return true;
        }

        let mut block_scope = scope.fork_for_block();
        block_scope.rspec_context = true;
        if matches!(method_name.as_ref(), "context" | "describe" | "feature")
            && let Some(arg) = call_node
                .arguments()
                .and_then(|args| args.arguments().iter().next())
        {
            let described_type = self.infer_node_type(class_name, &arg, parse_result, scope);
            if matches!(described_type, Type::Singleton(_)) {
                Self::set_bounded_dsl_binding(&mut block_scope, "described_class", described_type);
            }
        }
        let _ = self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
        true
    }
}
