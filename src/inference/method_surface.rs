//! Finds code in method bodies, blocks, and mixin hooks that extends a class at runtime.

use std::borrow::Cow;

use ruby_prism::{Node, ParseResult, Visit};

use super::param_flow::MAX_SCAN_DEPTH;
use super::plugins::known_class_body_dsl_method;
use super::{InferenceEngine, Scope};
use crate::prism_compat::LocationExt;
use crate::registry::{MacroSurfaceFacts, MixinKind};
use crate::types::Sym;

/// Calls on self that define methods Tyda does not replay from a macro body.
pub(super) const METHOD_DEFINING_CALLS: &[&str] = &[
    "class_eval",
    "class_exec",
    "module_eval",
    "module_exec",
    "instance_eval",
    "instance_exec",
    "define_method",
    "define_singleton_method",
    "attr",
    "attr_accessor",
    "attr_reader",
    "attr_writer",
    "alias_method",
];

/// Methods of a module that only read it, so a hook passing its target to them leaves the
/// target unchanged.
const REFLECTION_CALLS: &[&str] = &[
    "name",
    "to_s",
    "inspect",
    "hash",
    "class",
    "superclass",
    "ancestors",
    "included_modules",
    "include?",
    "is_a?",
    "kind_of?",
    "instance_of?",
    "respond_to?",
    "method_defined?",
    "public_method_defined?",
    "private_method_defined?",
    "protected_method_defined?",
    "instance_methods",
    "public_instance_methods",
    "const_defined?",
    "nil?",
    "frozen?",
    "equal?",
    "eql?",
    "==",
    "!=",
    "===",
    "<",
    "<=",
    ">",
    ">=",
    "<=>",
];

pub(super) fn mixin_kind_named(name: &str) -> Option<MixinKind> {
    match name {
        "include" => Some(MixinKind::Include),
        "extend" => Some(MixinKind::Extend),
        "prepend" => Some(MixinKind::Prepend),
        _ => None,
    }
}

fn is_dispatch_call(name: &str) -> bool {
    matches!(name, "send" | "public_send" | "__send__")
}

/// The method a call runs: its own name, or the literal name passed to `send`.
pub(super) fn dispatched_method_name<'pr>(
    call: &ruby_prism::CallNode<'pr>,
) -> Option<Cow<'pr, str>> {
    let name = String::from_utf8_lossy(call.name().as_slice());
    if !is_dispatch_call(&name) {
        return Some(name);
    }
    let first = call.arguments()?.arguments().iter().next()?;
    let name = match first.as_symbol_node() {
        Some(symbol) => String::from_utf8_lossy(symbol.unescaped()).into_owned(),
        None => String::from_utf8_lossy(first.as_string_node()?.unescaped()).into_owned(),
    };
    Some(Cow::Owned(name))
}

/// The number of leading arguments that name the method rather than pass modules.
pub(super) fn mixin_argument_offset(call: &ruby_prism::CallNode<'_>) -> usize {
    usize::from(is_dispatch_call(&String::from_utf8_lossy(
        call.name().as_slice(),
    )))
}

fn is_constant(node: &Node<'_>) -> bool {
    matches!(
        node,
        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
    )
}

fn is_self_receiver(call: &ruby_prism::CallNode<'_>) -> bool {
    call.receiver()
        .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }))
}

pub(super) fn is_method_defining_call(name: &str) -> bool {
    METHOD_DEFINING_CALLS.contains(&name)
}

fn defines_methods_on_self(name: &str) -> bool {
    METHOD_DEFINING_CALLS.contains(&name) || known_class_body_dsl_method(name)
}

/// Stops a walk below nodes that nest arbitrarily once the code is too deep to read. The
/// walker then reports the conservative answer.
macro_rules! stop_when_too_deep {
    () => {
        fn visit_branch_node_enter(&mut self, _node: Node<'pr>) {
            self.depth += 1;
            self.too_deep |= self.depth > MAX_SCAN_DEPTH;
        }

        fn visit_branch_node_leave(&mut self) {
            self.depth -= 1;
        }

        stop_when_too_deep! {
            visit_arguments_node, ArgumentsNode;
            visit_parentheses_node, ParenthesesNode;
            visit_array_node, ArrayNode;
            visit_hash_node, HashNode;
            visit_keyword_hash_node, KeywordHashNode;
            visit_assoc_node, AssocNode;
            visit_else_node, ElseNode;
            visit_block_node, BlockNode;
            visit_begin_node, BeginNode;
            visit_interpolated_string_node, InterpolatedStringNode;
            visit_embedded_statements_node, EmbeddedStatementsNode;
            visit_local_variable_write_node, LocalVariableWriteNode;
        }
    };
    ($($method:ident, $node:ident;)*) => {
        $(
            fn $method(&mut self, node: &ruby_prism::$node<'pr>) {
                if !self.too_deep {
                    ruby_prism::$method(self, node);
                }
            }
        )*
    };
}

/// Whether a statement can leave the method early.
#[derive(Default)]
struct ReturnScan {
    found: bool,
    depth: usize,
    too_deep: bool,
}

impl<'pr> Visit<'pr> for ReturnScan {
    stop_when_too_deep!();
    stop_when_too_deep! {
        visit_statements_node, StatementsNode;
    }

    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
    fn visit_lambda_node(&mut self, _node: &ruby_prism::LambdaNode<'pr>) {}
    fn visit_return_node(&mut self, _node: &ruby_prism::ReturnNode<'pr>) {
        self.found = true;
    }
}

/// The calls a method body runs on every call: its own statements up to the first one that
/// can return early. Each is identified by its source range.
fn definite_statement_calls(body: &Node<'_>) -> Vec<(usize, usize)> {
    let Some(statements) = body.as_statements_node() else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    for statement in statements.body().iter() {
        let mut scan = ReturnScan::default();
        scan.visit(&statement);
        if scan.found || scan.too_deep {
            break;
        }
        if statement.as_call_node().is_some() {
            let location = statement.location();
            calls.push((location.start_offset(), location.end_offset()));
        }
    }
    calls
}

/// What a method body or block does to classes: mixin calls on constants (`Foo.include Bar`)
/// and, for a class macro, what it does to `self`.
#[derive(Default)]
pub(super) struct SurfaceScan<'pr> {
    pub constant_receiver_mixins: Vec<Node<'pr>>,
    /// Mixin calls on self that run on every call of the method.
    pub self_mixins: Vec<Node<'pr>>,
    /// Receiverless calls written as statements, with whether they run on every call.
    pub statement_calls: Vec<(Sym, bool)>,
    pub defines_methods: bool,
    definite_calls: Vec<(usize, usize)>,
    depth: usize,
    /// Part of the code is too deep to read, so it may do anything.
    pub too_deep: bool,
}

impl SurfaceScan<'_> {
    fn for_method_body(body: &Node<'_>) -> Self {
        Self {
            definite_calls: definite_statement_calls(body),
            ..Self::default()
        }
    }

    fn runs_on_every_call(&self, call: &ruby_prism::CallNode<'_>) -> bool {
        let location = call.location();
        self.definite_calls
            .contains(&(location.start_offset(), location.end_offset()))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.constant_receiver_mixins.is_empty()
            && self.self_mixins.is_empty()
            && self.statement_calls.is_empty()
            && !self.defines_methods
            && !self.too_deep
    }
}

impl<'pr> Visit<'pr> for SurfaceScan<'pr> {
    stop_when_too_deep!();

    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
    fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}
    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}
    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}

    fn visit_statements_node(&mut self, node: &ruby_prism::StatementsNode<'pr>) {
        if self.too_deep {
            return;
        }
        for statement in node.body().iter() {
            let Some(call) = statement.as_call_node() else {
                continue;
            };
            if !is_self_receiver(&call) {
                continue;
            }
            let Some(name) = dispatched_method_name(&call) else {
                continue;
            };
            if mixin_kind_named(&name).is_some() || defines_methods_on_self(&name) {
                continue;
            }
            let definite = self.runs_on_every_call(&call);
            match self
                .statement_calls
                .iter_mut()
                .find(|(known, _)| known.as_str() == name)
            {
                Some((_, known_definite)) => *known_definite |= definite,
                None => self.statement_calls.push((Sym::new(&name), definite)),
            }
        }
        ruby_prism::visit_statements_node(self, node);
    }

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        let name = dispatched_method_name(node);
        let is_mixin = name.as_deref().and_then(mixin_kind_named).is_some();
        match node.receiver() {
            Some(receiver) if is_constant(&receiver) => {
                if is_mixin {
                    self.constant_receiver_mixins.push(node.as_node());
                }
            }
            Some(receiver) if !matches!(receiver, Node::SelfNode { .. }) => {}
            _ => {
                if is_mixin && self.runs_on_every_call(node) {
                    self.self_mixins.push(node.as_node());
                } else if is_mixin || name.as_deref().is_some_and(defines_methods_on_self) {
                    // A mixin that only some calls reach is not a fact about every caller.
                    self.defines_methods = true;
                }
            }
        }
        ruby_prism::visit_call_node(self, node);
    }
}

/// The body of `def self.included(base)` (or `extended` / `prepended`): its static mixin
/// calls on `base`, and whether it uses `base` in any other way that can change it.
pub(super) struct MixinHookScan<'b, 'pr> {
    base: &'b str,
    pub mixin_calls: Vec<Node<'pr>>,
    pub opens_base: bool,
    depth: usize,
    /// Part of the hook is too deep to read, so it may change its target.
    pub too_deep: bool,
}

impl<'b> MixinHookScan<'b, '_> {
    pub(super) fn new(base: &'b str) -> Self {
        Self {
            base,
            mixin_calls: Vec::new(),
            opens_base: false,
            depth: 0,
            too_deep: false,
        }
    }

    fn reads_base(&self, node: &Node<'_>) -> bool {
        node.as_local_variable_read_node()
            .is_some_and(|read| read.name().as_slice() == self.base.as_bytes())
    }
}

impl<'pr> Visit<'pr> for MixinHookScan<'_, 'pr> {
    stop_when_too_deep!();
    stop_when_too_deep! {
        visit_statements_node, StatementsNode;
    }

    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
    fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}
    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}
    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}

    fn visit_defined_node(&mut self, _node: &ruby_prism::DefinedNode<'pr>) {}

    fn visit_local_variable_read_node(&mut self, node: &ruby_prism::LocalVariableReadNode<'pr>) {
        if node.name().as_slice() == self.base.as_bytes() {
            self.opens_base = true;
        }
    }

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        if !node
            .receiver()
            .is_some_and(|receiver| self.reads_base(&receiver))
        {
            ruby_prism::visit_call_node(self, node);
            return;
        }
        match dispatched_method_name(node) {
            Some(name) if mixin_kind_named(&name).is_some() => {
                self.mixin_calls.push(node.as_node());
            }
            Some(name) if REFLECTION_CALLS.contains(&name.as_ref()) => {}
            _ => self.opens_base = true,
        }
        if let Some(arguments) = node.arguments() {
            self.visit_arguments_node(&arguments);
        }
        if let Some(block) = node.block() {
            self.visit(&block);
        }
    }
}

impl InferenceEngine<'_> {
    /// Adds the mixins a method body or block applies to constants (`Foo.include Bar` inside
    /// `def self.prepare` or a `to_prepare` block), as the same call at top level does.
    fn collect_constant_receiver_mixins(
        &mut self,
        class_name: &str,
        calls: &[Node<'_>],
        parse_result: &ParseResult<'_>,
    ) {
        for node in calls {
            let Some(call) = node.as_call_node() else {
                continue;
            };
            let Some(kind) = dispatched_method_name(&call)
                .as_deref()
                .and_then(mixin_kind_named)
            else {
                continue;
            };
            self.collect_mixin_scoped(
                class_name,
                &call,
                parse_result,
                kind,
                mixin_argument_offset(&call),
                &Scope::default(),
            );
        }
    }

    pub(super) fn collect_block_surface(
        &mut self,
        class_name: &str,
        call: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let Some(block) = call.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let Some(body) = block.body() else {
            return;
        };
        let mut scan = SurfaceScan::default();
        scan.visit(&body);
        self.collect_constant_receiver_mixins(
            class_name,
            &scan.constant_receiver_mixins,
            parse_result,
        );
    }

    /// Collects what a method body does to class surfaces: mixins on constants now, and the
    /// facts a class-body call of this method applies to its caller later.
    pub(super) fn collect_method_body_surface(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let mut scan = SurfaceScan::default();
        if let Some(body) = def_node.body() {
            scan = SurfaceScan::for_method_body(&body);
            scan.visit(&body);
        }
        self.collect_constant_receiver_mixins(
            class_name,
            &scan.constant_receiver_mixins,
            parse_result,
        );
        // Only a class method, or a module method a class can extend, runs as a class macro.
        let may_be_macro = is_singleton || self.current_scope_is_module(class_name);
        if !may_be_macro || scan.is_empty() {
            self.registry
                .record_macro_surface_facts(class_name, method_name, is_singleton, None);
            return;
        }
        let mut defines_methods = scan.defines_methods || scan.too_deep;
        let mut mixins: Vec<(Sym, MixinKind)> = Vec::new();
        for node in &scan.self_mixins {
            let Some(call) = node.as_call_node() else {
                continue;
            };
            let Some(kind) = dispatched_method_name(&call)
                .as_deref()
                .and_then(mixin_kind_named)
            else {
                continue;
            };
            let Some(arguments) = call.arguments() else {
                continue;
            };
            for argument in arguments
                .arguments()
                .iter()
                .skip(mixin_argument_offset(&call))
            {
                let module_name = self.resolve_constant_path(&argument, parse_result);
                if module_name == "Unknown" {
                    defines_methods = true;
                    continue;
                }
                let entry = (Sym::new(&module_name), kind.clone());
                if !mixins.contains(&entry) {
                    mixins.push(entry);
                }
            }
        }
        let facts = (!mixins.is_empty() || !scan.statement_calls.is_empty() || defines_methods)
            .then(|| MacroSurfaceFacts {
                method: Sym::new(method_name),
                is_singleton,
                mixins: mixins.into_boxed_slice(),
                calls: scan.statement_calls.into_boxed_slice(),
                defines_methods,
            });
        self.registry
            .record_macro_surface_facts(class_name, method_name, is_singleton, facts);
    }

    /// A receiverless class-body call of a macro written in Ruby source applies the macro's
    /// mixins and open surface to the class; a macro defined later is resolved after merge.
    pub(super) fn collect_source_class_macro_surface(
        &mut self,
        class_name: &str,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
    ) {
        if call_node.receiver().is_some() {
            return;
        }
        if self
            .registry
            .apply_source_class_macro_surface(class_name, method_name)
            .is_none()
        {
            self.registry
                .push_unresolved_class_macro_call(class_name, method_name);
        }
    }
}
