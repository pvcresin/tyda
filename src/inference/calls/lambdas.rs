//! Lambdas called through local bindings.

use crate::inference::*;

static DEBUG_LAMBDA: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var("DBG_LAMBDA").is_ok());

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn infer_lambda_block_param_types_from_call_sites_at(
        &mut self,
        class_name: &str,
        lambda_start: usize,
        required_count: usize,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> Option<Vec<Type>> {
        if required_count == 0 {
            return None;
        }
        let root = parse_result.node();
        let var_name = Self::find_binding_name_for_lambda(&root, lambda_start)?;

        let mut aggregates: Vec<Vec<Type>> = vec![Vec::new(); required_count];
        let snap_enabled = self.record_hover_snapshots;
        self.record_hover_snapshots = false;
        self.collect_lambda_call_arg_types(
            class_name,
            &root,
            &var_name,
            lambda_start,
            parse_result,
            scope,
            &mut aggregates,
        );
        self.record_hover_snapshots = snap_enabled;

        if aggregates.iter().all(Vec::is_empty) {
            return None;
        }
        Some(
            aggregates
                .into_iter()
                .map(|tys| {
                    if tys.is_empty() {
                        Type::Untyped
                    } else {
                        Type::from_type_vec(tys)
                    }
                })
                .collect(),
        )
    }

    fn find_binding_name_for_lambda(root: &Node<'_>, lambda_start: usize) -> Option<String> {
        match root {
            Node::LocalVariableWriteNode { .. } => {
                let write = root.as_local_variable_write_node()?;
                if write.value().location().start_offset() == lambda_start {
                    return Some(String::from_utf8_lossy(write.name().as_slice()).to_string());
                }
            }
            Node::ConstantWriteNode { .. } => {
                let write = root.as_constant_write_node()?;
                if write.value().location().start_offset() == lambda_start {
                    return Some(String::from_utf8_lossy(write.name().as_slice()).to_string());
                }
            }
            _ => {}
        }
        if let Some(p) = root.as_program_node() {
            for n in p.statements().body().iter() {
                if let Some(name) = Self::find_binding_name_for_lambda(&n, lambda_start) {
                    return Some(name);
                }
            }
        } else if let Some(s) = root.as_statements_node() {
            for n in s.body().iter() {
                if let Some(name) = Self::find_binding_name_for_lambda(&n, lambda_start) {
                    return Some(name);
                }
            }
        } else if let Some(c) = root.as_class_node()
            && let Some(body) = c.body()
            && let Some(name) = Self::find_binding_name_for_lambda(&body, lambda_start)
        {
            return Some(name);
        } else if let Some(m) = root.as_module_node()
            && let Some(body) = m.body()
            && let Some(name) = Self::find_binding_name_for_lambda(&body, lambda_start)
        {
            return Some(name);
        } else if let Some(d) = root.as_def_node()
            && let Some(body) = d.body()
            && let Some(name) = Self::find_binding_name_for_lambda(&body, lambda_start)
        {
            return Some(name);
        } else if let Some(b) = root.as_begin_node()
            && let Some(s) = b.statements()
        {
            for n in s.body().iter() {
                if let Some(name) = Self::find_binding_name_for_lambda(&n, lambda_start) {
                    return Some(name);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_lambda_call_arg_types(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        var_name: &str,
        lambda_start: usize,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
        aggregates: &mut Vec<Vec<Type>>,
    ) {
        if let Some(call) = node.as_call_node() {
            let call_start = call.location().start_offset();
            let method_bytes = call.name();
            let method_name = String::from_utf8_lossy(method_bytes.as_slice());
            let is_call_like = matches!(method_name.as_ref(), "call" | "()" | "[]");
            if call_start > lambda_start
                && is_call_like
                && let Some(recv) = call.receiver()
                && Self::receiver_matches_binding(&recv, var_name)
                && let Some(args_node) = call.arguments()
            {
                if *DEBUG_LAMBDA {
                    eprintln!(
                        "DBG_LAMBDA matched call_site offset={call_start} method={method_name}"
                    );
                }
                for (idx, arg) in args_node.arguments().iter().enumerate() {
                    if idx >= aggregates.len() {
                        break;
                    }
                    let ty = self.infer_node_type(class_name, &arg, parse_result, scope);
                    if *DEBUG_LAMBDA {
                        eprintln!("DBG_LAMBDA   arg[{idx}] ty={ty}");
                    }
                    if !matches!(ty, Type::Untyped | Type::Todo) {
                        aggregates[idx].push(ty);
                    }
                }
            }
        }
        if let Some(p) = node.as_program_node() {
            for n in p.statements().body().iter() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &n,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
        } else if let Some(s) = node.as_statements_node() {
            for n in s.body().iter() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &n,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
        } else if let Some(c) = node.as_class_node() {
            if let Some(body) = c.body() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &body,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
        } else if let Some(m) = node.as_module_node() {
            if let Some(body) = m.body() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &body,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
        } else if let Some(d) = node.as_def_node() {
            if let Some(body) = d.body() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &body,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
        } else if let Some(b) = node.as_begin_node() {
            if let Some(s) = b.statements() {
                for n in s.body().iter() {
                    self.collect_lambda_call_arg_types(
                        class_name,
                        &n,
                        var_name,
                        lambda_start,
                        parse_result,
                        scope,
                        aggregates,
                    );
                }
            }
        } else if let Some(w) = node.as_constant_write_node() {
            let value = w.value();
            self.collect_lambda_call_arg_types(
                class_name,
                &value,
                var_name,
                lambda_start,
                parse_result,
                scope,
                aggregates,
            );
        } else if let Some(w) = node.as_local_variable_write_node() {
            let value = w.value();
            self.collect_lambda_call_arg_types(
                class_name,
                &value,
                var_name,
                lambda_start,
                parse_result,
                scope,
                aggregates,
            );
        } else if let Some(call) = node.as_call_node() {
            if let Some(recv) = call.receiver() {
                self.collect_lambda_call_arg_types(
                    class_name,
                    &recv,
                    var_name,
                    lambda_start,
                    parse_result,
                    scope,
                    aggregates,
                );
            }
            if let Some(args) = call.arguments() {
                for a in args.arguments().iter() {
                    self.collect_lambda_call_arg_types(
                        class_name,
                        &a,
                        var_name,
                        lambda_start,
                        parse_result,
                        scope,
                        aggregates,
                    );
                }
            }
        }
    }

    pub(in crate::inference) fn receiver_matches_binding(node: &Node<'_>, var_name: &str) -> bool {
        if let Some(lvr) = node.as_local_variable_read_node() {
            return String::from_utf8_lossy(lvr.name().as_slice()) == var_name;
        }
        if let Some(cr) = node.as_constant_read_node() {
            return String::from_utf8_lossy(cr.name().as_slice()) == var_name;
        }
        false
    }
}
