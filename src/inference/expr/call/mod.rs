//! Calls (`CallNode`): the entry point, calls on implicit `self`, and calls with a receiver.

use crate::inference::*;
use std::ops::ControlFlow;

mod receiver_blocks;
mod receiver_call;
mod receiver_core;
mod self_call;

/// A call on implicit `self`, as the dispatch stages of `infer_receiverless_call` read it.
#[derive(Clone, Copy)]
pub(in crate::inference) struct SelfCall<'c> {
    pub(in crate::inference) class_name: &'c str,
    pub(in crate::inference) node: &'c Node<'c>,
    pub(in crate::inference) implicit_self_type: &'c Type,
    /// A block such as `instance_eval` changed `self`.
    pub(in crate::inference) self_overridden: bool,
    pub(in crate::inference) parse_result: &'c ParseResult<'c>,
    pub(in crate::inference) scope: &'c Scope,
}

/// A call with an explicit receiver once the receiver is inferred, as the dispatch stages of
/// `infer_receiver_call` read it. The method name stays apart: the stages may alias it.
#[derive(Clone, Copy)]
pub(in crate::inference) struct ReceiverCall<'c> {
    pub(in crate::inference) class_name: &'c str,
    pub(in crate::inference) node: &'c Node<'c>,
    pub(in crate::inference) receiver_type: &'c Type,
    /// The receiver a safe navigation call (`&.`, `try`) dispatches on.
    pub(in crate::inference) safe_nav_receiver_type: &'c Type,
    pub(in crate::inference) nil_safe_dispatch: bool,
    pub(in crate::inference) safe_nav_adds_nil: bool,
    pub(in crate::inference) defer_safe_navigation: bool,
    pub(in crate::inference) parse_result: &'c ParseResult<'c>,
    pub(in crate::inference) scope: &'c Scope,
}

impl ReceiverCall<'_> {
    /// A dispatch result as the call returns it under safe navigation.
    pub(in crate::inference) fn wrap(&self, ty: Type) -> Type {
        if self.safe_nav_adds_nil {
            Type::from_type_vec_preserve_untyped(vec![ty, Type::Nil])
        } else if self.defer_safe_navigation {
            Type::deferred_safe_navigation(self.receiver_type.clone(), ty)
        } else {
            ty
        }
    }
}

/// The call's arguments and the results of source methods that `collect_receiver_call_site`
/// leaves for the stages after it.
#[derive(Default)]
pub(in crate::inference) struct ReceiverCallArgs {
    pub(in crate::inference) call_arg_types_for_generic: Vec<Type>,
    pub(in crate::inference) call_kw_arg_types_for_generic: HashMap<String, Type>,
    /// Set once the two above hold the call's arguments as inferred.
    pub(in crate::inference) call_args_collected: bool,
    pub(in crate::inference) user_defined_block_call_result: Option<Type>,
    pub(in crate::inference) block_uses_rbs_signature: bool,
    pub(in crate::inference) first_pass_block_return: Option<Type>,
    pub(in crate::inference) user_defined_no_block_enumerator_result: Option<Type>,
}

impl<'a> InferenceEngine<'a> {
    /// `Break` carries a result that skips the node's inline type assertion.
    pub(in crate::inference) fn infer_call_node(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> ControlFlow<Type, Type> {
        let call_node = node.as_call_node().expect("must be CallNode");
        let _trace_site = self.enter_trace_site(class_name, node, parse_result, scope);
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        self.record_regexp_block_captures(&call_node);
        self.record_proc_param_call(class_name, &call_node, parse_result, scope);
        if call_node.receiver().is_none() {
            self.record_define_method_macro(class_name, &call_node, parse_result, scope);
        }

        if let Some(sorbet_type) = self.try_resolve_sorbet_assertion(
            class_name,
            &call_node,
            &method_name,
            parse_result,
            scope,
        ) {
            return ControlFlow::Break(sorbet_type);
        }

        if let Some(rails_type) =
            self.try_resolve_controller_respond_to(class_name, &method_name, &call_node)
        {
            return ControlFlow::Break(rails_type);
        }

        if call_node.receiver().is_none() {
            ControlFlow::Continue(self.infer_receiverless_call(
                class_name,
                node,
                method_name,
                parse_result,
                scope,
            ))
        } else {
            self.infer_receiver_call(class_name, node, method_name, parse_result, scope)
        }
    }
}
