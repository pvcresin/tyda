//! Ruby refinements (`refine` / `using`).

use super::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_refinement_call(
        &mut self,
        module_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        let Some(args) = call_node.arguments() else {
            return false;
        };
        let Some(first_arg) = args.arguments().iter().next() else {
            return false;
        };
        let (Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }) = &first_arg else {
            return false;
        };
        let name = self
            .resolve_constant_path(&first_arg, parse_result)
            .trim_scope_prefix()
            .to_string();
        match method_name.as_ref() {
            "using" => {
                let targets = self
                    .refinement_modules
                    .get(&name)
                    .cloned()
                    .unwrap_or_default();
                self.refinement_uses
                    .push((call_node.location().start_offset(), targets.clone()));
                self.active_refinements.extend(targets);
                true
            }
            "refine" => {
                let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
                    return false;
                };
                let Some(body) = block.body() else {
                    return false;
                };
                let Some(statements) = body.as_statements_node() else {
                    return false;
                };
                let target = name;
                let mut methods = Vec::new();
                for child in statements.body().iter() {
                    let Some(def_node) = child.as_def_node() else {
                        continue;
                    };
                    let method_name =
                        String::from_utf8_lossy(def_node.name().as_slice()).to_string();
                    let (_, param_infos) =
                        self.collect_param_info(&def_node, module_name, parse_result);
                    let mut method_scope = Scope {
                        method_name: Some(method_name.clone()),
                        method_context_singleton_dispatch: Some(false),
                        self_override: Some(Type::Class(Sym::new(&target))),
                        ..Default::default()
                    };
                    let mut positional_index = 0;
                    for param in &param_infos {
                        match param.kind {
                            ParamKind::Required | ParamKind::Optional => {
                                if !param.name.is_empty() {
                                    method_scope.set(&param.name, Type::ParamRef(positional_index));
                                }
                                positional_index += 1;
                            }
                            ParamKind::Rest => {
                                if !param.name.is_empty() {
                                    method_scope.set(
                                        &param.name,
                                        Type::Array(Some(Box::new(Type::ParamRef(
                                            positional_index,
                                        )))),
                                    );
                                }
                                positional_index += 1;
                            }
                            ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                                if !param.name.is_empty() {
                                    method_scope.set(
                                        &param.name,
                                        Type::KeywordParamRef(Sym::new(&param.name)),
                                    );
                                }
                            }
                            ParamKind::DoubleRest | ParamKind::Block => {}
                        }
                    }
                    let raw_return_type = def_node
                        .body()
                        .map(|body| {
                            self.infer_body_return_type(
                                module_name,
                                &body,
                                parse_result,
                                &mut method_scope,
                            )
                        })
                        .unwrap_or(Type::Nil);
                    methods.push((
                        method_name,
                        LocalSingletonMethod {
                            param_infos,
                            raw_return_type,
                        },
                    ));
                }
                if methods.is_empty() {
                    return true;
                }
                let target_methods = self.refinement_methods.entry(target.clone()).or_default();
                for (method_name, method) in methods {
                    target_methods.insert(method_name, method);
                }
                self.refinement_modules
                    .entry(module_name.to_string())
                    .or_default()
                    .push(target);
                true
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn active_refinement_set_at(
        &self,
        offset: usize,
    ) -> Arc<HashSet<String>> {
        let mut active = HashSet::new();
        for (use_offset, targets) in &self.refinement_uses {
            if *use_offset > offset {
                continue;
            }
            active.extend(targets.iter().cloned());
        }
        Arc::new(active)
    }

    pub(in crate::inference) fn resolve_refinement_method_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        if scope.active_refinements.is_empty() || matches!(receiver_type, Type::Singleton(_)) {
            return None;
        }
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        self.ensure_class_available("Object");
        let target = self.active_refinement_owner(&receiver_class, method_name, scope)?;
        let method = self
            .refinement_methods
            .get(&target)
            .and_then(|methods| methods.get(method_name))?
            .clone();
        let (arg_types, keyword_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        let bound = argument_binding::bind_arguments(
            &method.param_infos,
            &arg_types,
            &keyword_types,
            ArgumentRules::Method,
        );
        Some(Self::substitute_param_refs_with_keywords(
            &method.raw_return_type,
            &bound.positional,
            &bound.keywords,
        ))
    }

    pub(in crate::inference) fn rbs_refinement_lookup_names(
        receiver_class: &str,
        method_name: &str,
    ) -> Vec<String> {
        let mut names = Vec::new();
        Self::push_unique_name(&mut names, method_name);
        for alias in Self::method_aliases(method_name) {
            Self::push_unique_name(&mut names, &alias);
        }
        if matches!(receiver_class, "Array" | "String") && method_name == "slice" {
            Self::push_unique_name(&mut names, "[]");
        }
        names
    }

    fn push_unique_name(names: &mut Vec<String>, name: &str) {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }

    /// An ancestor's active refinement applies unless a class earlier in the method resolution
    /// order defines the method.
    fn active_refinement_owner(
        &self,
        class_name: &str,
        method_name: &str,
        scope: &Scope,
    ) -> Option<String> {
        let is_refined = |owner: &str| {
            scope.active_refinements.contains(owner)
                && self
                    .refinement_methods
                    .get(owner)
                    .is_some_and(|methods| methods.contains_key(method_name))
        };
        if is_refined(class_name) {
            return Some(class_name.to_string());
        }
        if !scope
            .active_refinements
            .iter()
            .any(|owner| is_refined(owner))
        {
            return None;
        }
        for ancestor in self.registry.ordered_ancestor_names(class_name)? {
            if is_refined(&ancestor) {
                return Some(ancestor.to_string());
            }
            if self
                .registry
                .lookup_method_def(&ancestor, method_name, false)
                .is_some()
            {
                return None;
            }
        }
        None
    }

    pub(in crate::inference) fn active_refinement_overrides_instance_method(
        &self,
        class_name: &str,
        method_name: &str,
        scope: &Scope,
    ) -> bool {
        self.active_refinement_owner(class_name, method_name, scope)
            .is_some()
            || self
                .registry
                .resolve_instance_method_call_owners(class_name, method_name)
                .iter()
                .any(|owner| {
                    scope.active_refinements.contains(owner)
                        && self
                            .refinement_methods
                            .get(owner)
                            .is_some_and(|methods| methods.contains_key(method_name))
                })
    }
}
