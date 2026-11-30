//! Lexical nesting (cref) of definitions and method bodies.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_nested_definition_name(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> String {
        if let Some(path) = Self::self_qualified_definition_path(name_node) {
            return if class_name == "Object" {
                path.join("::")
            } else {
                format!("{class_name}::{}", path.join("::"))
            };
        }
        let raw = self.resolve_constant_path(name_node, parse_result);
        if raw.starts_with("::") {
            return raw.trim_scope_prefix().to_string();
        }
        if let Some((prefix, rest)) = raw.rsplit_once("::") {
            if let Some(owner) = self.canonicalize_namespace(prefix, class_name) {
                return if owner == "Object" {
                    rest.to_string()
                } else {
                    crate::sym::join_scope(&owner, rest)
                };
            }
            let nesting = self.nesting_owner(class_name);
            return if nesting == "Object" {
                raw
            } else {
                crate::sym::join_scope(nesting, &raw)
            };
        }
        let nesting = self.nesting_owner(class_name);
        let name = if nesting == "Object" {
            raw
        } else {
            crate::sym::join_scope(nesting, &raw)
        };
        self.reopened_alias_target(&name).unwrap_or(name)
    }

    /// `class Alias` after `Alias = Foo` reopens `Foo`.
    fn reopened_alias_target(&self, name: &str) -> Option<String> {
        if Self::is_real_class_data(&self.registry, name) {
            return None;
        }
        let (owner, const_name) = Self::constant_owner_and_name(name);
        if self
            .registry
            .constant_is_namespace_alias(&owner, &const_name)
            != Some(true)
        {
            return None;
        }
        match self.constants.get(name)? {
            Type::Singleton(target) if target.as_str() != name => Some(target.to_string()),
            _ => None,
        }
    }

    pub(in crate::inference) fn const_receiver_method_owner(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        in_singleton_class: bool,
    ) -> (String, Option<String>) {
        let Some(receiver) = def_node.receiver() else {
            return (class_name.to_string(), None);
        };
        // `def (Outer::Foo).name` puts the receiver in parentheses.
        let receiver = Self::def_receiver_expression(&receiver).unwrap_or(receiver);
        if matches!(receiver, Node::SelfNode { .. }) {
            return (class_name.to_string(), None);
        }
        if !matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return (class_name.to_string(), None);
        }
        let raw = self.resolve_constant_path(&receiver, parse_result);
        if raw == "Unknown" {
            return (class_name.to_string(), None);
        }
        let owner = self
            .canonicalize_namespace(&raw, class_name)
            .unwrap_or_else(|| raw.trim_scope_prefix().to_string());
        let cvar_owner = if owner != class_name && !in_singleton_class {
            Some(class_name.to_string())
        } else {
            None
        };
        (owner, cvar_owner)
    }

    pub(in crate::inference) fn with_cleared_cref<R>(
        &mut self,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let prev = self.current_cref.take();
        let result = f(self);
        self.current_cref = prev;
        result
    }

    /// Runs `f` with the cref chain of a `class`/`module` body named `full_name`
    /// written inside `enclosing`.
    pub(in crate::inference) fn with_definition_nesting<R>(
        &mut self,
        enclosing: &str,
        full_name: &str,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let in_enclosing_chain =
            |scope: &str| scope == enclosing || enclosing.starts_with(&format!("{scope}::"));
        let mut skipped: Vec<String> = self
            .lexical_skipped_scopes
            .iter()
            .filter(|scope| scope.as_str() != full_name)
            .cloned()
            .collect();
        let mut scope = full_name.rsplit_once("::").map(|(parent, _)| parent);
        while let Some(s) = scope {
            if in_enclosing_chain(s) {
                break;
            }
            skipped.push(s.to_string());
            scope = s.rsplit_once("::").map(|(parent, _)| parent);
        }
        let parent = (enclosing != "Object" && !full_name.starts_with(&format!("{enclosing}::")))
            .then(|| enclosing.to_string());
        let prev_skipped = std::mem::replace(&mut self.lexical_skipped_scopes, skipped);
        let pushed_parent = parent.is_some();
        if let Some(parent) = parent {
            self.lexical_parent_stack.push(parent);
        }
        let result = f(self);
        if pushed_parent {
            self.lexical_parent_stack.pop();
        }
        self.lexical_skipped_scopes = prev_skipped;
        result
    }

    pub(in crate::inference) fn enter_method_body_context(
        &mut self,
        ctx: MethodBodyContext,
    ) -> MethodBodyContext {
        MethodBodyContext {
            lexical_parents: std::mem::replace(&mut self.lexical_parent_stack, ctx.lexical_parents),
            lexical_skipped_scopes: std::mem::replace(
                &mut self.lexical_skipped_scopes,
                ctx.lexical_skipped_scopes,
            ),
            singleton_constants_owner: std::mem::replace(
                &mut self.looking_up_singleton_constants_of,
                ctx.singleton_constants_owner,
            ),
            cvar_owner: std::mem::replace(&mut self.cvar_owner_override, ctx.cvar_owner),
        }
    }

    pub(in crate::inference) fn resolve_singleton_class_owner(
        &mut self,
        class_name: &str,
        expr: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Option<String> {
        match expr {
            Node::SelfNode { .. } => Some(class_name.to_string()),
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                let raw = self.resolve_constant_path(expr, parse_result);
                if raw == "Unknown" {
                    return None;
                }
                match self.resolve_constant_type_in_scope(&raw, class_name) {
                    Type::Singleton(owner) => Some(owner.to_string()),
                    _ => {
                        let owner = raw.trim_scope_prefix();
                        self.ensure_class_available(owner);
                        Self::is_real_class_data(&self.registry, owner).then(|| owner.to_string())
                    }
                }
            }
            _ => None,
        }
    }
}
