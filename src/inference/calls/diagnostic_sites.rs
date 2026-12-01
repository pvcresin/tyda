//! Call sites kept for diagnostics.

use crate::inference::*;

enum ConstReceiverPath {
    Static(String),
    DynamicResolved(String),
    DynamicUnknown,
}

impl<'a> InferenceEngine<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn record_arg_check_site(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        receiver_type: &Type,
        method_name: &str,
        is_singleton: bool,
        class_name: &str,
        method_context: Option<&str>,
        method_context_singleton_dispatch: Option<bool>,
        positional_types: &[Type],
        kw_types: &HashMap<String, Type>,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let is_operator = matches!(
            method_name,
            "+" | "-"
                | "*"
                | "/"
                | "%"
                | "**"
                | "<<"
                | ">>"
                | "&"
                | "|"
                | "^"
                | "~"
                | "!"
                | "+@"
                | "-@"
                | "=="
                | "==="
                | "!="
                | "=~"
                | "!~"
                | "<=>"
                | "<"
                | ">"
                | "<="
                | ">="
                | "[]"
                | "`"
        );
        let is_identifier = method_name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_');
        let is_assignment = method_name.ends_with('=')
            && !matches!(method_name, "==" | "===" | "!=" | "=~" | "<=" | ">=");
        if is_assignment
            || !(is_identifier || is_operator)
            || (is_operator && !Self::receiver_may_resolve_to_union(receiver_type))
        {
            return;
        }
        let (positional_spans, kw_spans, pos_splat_or_fwd, kwsplat) =
            Self::collect_call_arg_spans(call_node, parse_result);
        // A forwarding argument has no source span of its own, so it can be
        // recorded without requiring the inferred placeholder count to match.
        if positional_spans.len() != positional_types.len() && !pos_splat_or_fwd {
            return;
        }
        let mut args: Vec<ArgCheckArg> = Vec::new();
        let mut inferred_index = 0usize;
        let mut past_unknown_positional = false;
        for (index, span) in positional_spans.iter().enumerate() {
            let ty = if past_unknown_positional {
                None
            } else {
                let ty = positional_types.get(inferred_index);
                if span.is_none() {
                    past_unknown_positional = true;
                } else {
                    inferred_index = inferred_index.saturating_add(1);
                }
                ty
            };
            if let Some((start, end)) = span
                && start < end
                && let Some(ty) = ty
            {
                args.push(ArgCheckArg {
                    start: *start,
                    end: *end,
                    ty: ty.clone(),
                    keyword: None,
                    positional_index: Some(index),
                });
            }
        }
        for (name, (start, end)) in &kw_spans {
            if start < end
                && let Some(ty) = kw_types.get(name)
            {
                args.push(ArgCheckArg {
                    start: *start,
                    end: *end,
                    ty: ty.clone(),
                    keyword: Some(name.clone()),
                    positional_index: None,
                });
            }
        }
        let Some(msg_loc) = call_node.message_loc() else {
            return;
        };
        let keyword_names: Vec<String> = kw_spans.iter().map(|(name, _)| name.clone()).collect();
        let block_shape = self
            .record_hover_snapshots
            .then(|| {
                call_node
                    .block()
                    .and_then(|block| block.as_block_node())
                    .map(|block| Self::hover_block_shape(&block))
            })
            .flatten();
        self.arg_check_sites.push(ArgCheckSite {
            receiver_type: receiver_type.clone(),
            method_name: method_name.to_string(),
            is_singleton,
            safe_navigation: call_node.is_safe_navigation(),
            class_context: class_name.to_string(),
            method_context: method_context.map(str::to_string),
            method_context_singleton_dispatch,
            args,
            positional_count: if pos_splat_or_fwd {
                positional_spans.len()
            } else {
                positional_types.len()
            },
            has_pos_splat: pos_splat_or_fwd,
            keyword_names,
            has_kwsplat: kwsplat,
            block_shape,
            block_return_type: None,
            call_start: msg_loc.start_offset(),
            call_end: msg_loc.end_offset(),
        });
    }

    pub(in crate::inference) fn record_hover_block_return(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        block_return_type: Type,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let Some(msg_loc) = call_node.message_loc() else {
            return;
        };
        let call_start = msg_loc.start_offset();
        let call_end = msg_loc.end_offset();
        if self.arg_check_site_index_len > self.arg_check_sites.len() {
            self.arg_check_site_index.clear();
            self.arg_check_site_index_len = 0;
        }
        // Sites with the same coalescing key merge later, so only the newest of them holds the value.
        for index in self.arg_check_site_index_len..self.arg_check_sites.len() {
            let span = (
                self.arg_check_sites[index].call_start,
                self.arg_check_sites[index].call_end,
            );
            let holders = self.arg_check_site_index.entry(span).or_default();
            let same_key = holders.iter().position(|&holder| {
                self.arg_check_sites[holder].has_same_coalescing_key(&self.arg_check_sites[index])
            });
            if let Some(position) = same_key {
                let previous = std::mem::replace(&mut holders[position], index);
                let value = self.arg_check_sites[previous].block_return_type.take();
                self.arg_check_sites[index].block_return_type = value;
            } else {
                holders.push(index);
            }
        }
        self.arg_check_site_index_len = self.arg_check_sites.len();
        let Some(holders) = self.arg_check_site_index.get(&(call_start, call_end)) else {
            return;
        };
        for &index in holders {
            self.arg_check_sites[index].block_return_type = Some(block_return_type.clone());
        }
    }

    pub(in crate::inference) fn record_unresolved_constant_receiver(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) {
        if !self.record_hover_snapshots && self.coverage_recorder.is_none() {
            return;
        }
        let Some(receiver) = call_node.receiver() else {
            return;
        };
        if !matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return;
        }
        // For a constant path whose owner side is dynamic (`self::` / `self.class::` / a variable or expression receiver), only connect it to `Foo::CONST` when the owner's type statically resolves to a single concrete class. If it doesn't resolve, the owner is unknown, and we don't declare it "undefined" (a zero-false-positive policy —
        // in terms of the diagnostic's three-valued principle, that's Unknown rather than No).
        let Some(name) =
            self.constant_receiver_diagnostic_name(&receiver, parse_result, class_name, scope)
        else {
            return;
        };
        if name.is_empty() || name == "Unknown" {
            return;
        }
        let loc = receiver.location();
        let (start, end) = (loc.start_offset(), loc.end_offset());
        if start >= end {
            return;
        }
        let site = UnresolvedConstantSite {
            start,
            end,
            name,
            class_context: class_name.to_string(),
        };
        let is_unresolved = self.registry.class_data_for(&site.name).is_none()
            && !self.constant_is_declared(&site.name, &site.class_context)
            && !self.constant_resolves_to_concrete(&site.name, &site.class_context);
        if is_unresolved && let Some(recorder) = self.coverage_recorder.as_mut() {
            recorder.record_unresolved_constant_site(site.clone());
        }
        if self.record_hover_snapshots {
            self.unresolved_constant_sites.push(site);
        }
    }

    fn constant_receiver_diagnostic_name(
        &mut self,
        receiver: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> Option<String> {
        match self.resolve_constant_receiver_path(receiver, parse_result, class_name, scope) {
            ConstReceiverPath::Static(name) | ConstReceiverPath::DynamicResolved(name) => {
                Some(name.strip_prefix("::").unwrap_or(&name).to_string())
            }
            ConstReceiverPath::DynamicUnknown => None,
        }
    }

    fn resolve_constant_receiver_path(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> ConstReceiverPath {
        if let Some(const_node) = node.as_constant_read_node() {
            return ConstReceiverPath::Static(
                String::from_utf8_lossy(const_node.name().as_slice()).to_string(),
            );
        }
        if let Some(path_node) = node.as_constant_path_node() {
            let Some(name) = path_node.name() else {
                return ConstReceiverPath::DynamicUnknown;
            };
            let child = String::from_utf8_lossy(name.as_slice()).to_string();
            let Some(parent) = path_node.parent() else {
                return ConstReceiverPath::Static(child);
            };
            return match self.resolve_constant_receiver_path(
                &parent,
                parse_result,
                class_name,
                scope,
            ) {
                ConstReceiverPath::Static(owner) => {
                    ConstReceiverPath::Static(crate::sym::join_scope(&owner, &child))
                }
                ConstReceiverPath::DynamicResolved(owner) => {
                    ConstReceiverPath::DynamicResolved(crate::sym::join_scope(&owner, &child))
                }
                ConstReceiverPath::DynamicUnknown => ConstReceiverPath::DynamicUnknown,
            };
        }
        // A root that isn't a constant (`self` / `self.class` / a variable / a method return).
        // `self` depends on includes/subclasses, and a method return's type inference is uncertain, so neither is widened to a single resolved class and both are treated as Unknown. Only for variable/expression receivers do we infer the type, and only resolve the owner when it's a single concrete `Singleton(Foo)`.
        if matches!(node, Node::SelfNode { .. }) || node.as_call_node().is_some() {
            return ConstReceiverPath::DynamicUnknown;
        }
        match self.infer_node_type(class_name, node, parse_result, scope) {
            Type::Singleton(name) => {
                let name = name.as_str();
                if !name.is_empty() && name != "Unknown" {
                    ConstReceiverPath::DynamicResolved(name.to_string())
                } else {
                    ConstReceiverPath::DynamicUnknown
                }
            }
            _ => ConstReceiverPath::DynamicUnknown,
        }
    }
}
