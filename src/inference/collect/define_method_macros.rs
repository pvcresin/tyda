//! Methods that call `define_method` with names built from their arguments.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// Keeps `define_method(name) { |x| ... }` in a class method body as a template, when the
    /// name is built from literals and the class method's arguments.
    pub(in crate::inference) fn record_define_method_macro(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if call_node.name().as_slice() != b"define_method"
            || !scope.singleton_dispatch
            || self.replaying_method_body
            || !self
                .macro_define_method_offsets
                .contains(&call_node.location().start_offset())
        {
            return;
        }
        let Some(class_method) = scope.method_name.as_deref() else {
            return;
        };
        let Some(name_node) = call_node
            .arguments()
            .and_then(|arguments| arguments.arguments().iter().next())
        else {
            return;
        };
        let Some(name) = Self::macro_name_parts(&name_node, scope) else {
            return;
        };
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let mut param_names = Vec::new();
        if let Some(params) = block.parameters() {
            let Some(inner) = params
                .as_block_parameters_node()
                .and_then(|params| params.parameters())
            else {
                return;
            };
            if inner.optionals().iter().next().is_some()
                || inner.rest().is_some()
                || inner.posts().iter().next().is_some()
                || inner.keywords().iter().next().is_some()
                || inner.keyword_rest().is_some()
                || inner.block().is_some()
            {
                return;
            }
            for required in inner.requireds().iter() {
                let Some(param_name) = Self::extract_param_name(&required) else {
                    return;
                };
                param_names.push(param_name);
            }
        }
        // The class method's arguments move after the block's own parameters.
        let shift = param_names.len();
        let mut outer_refs = Vec::new();
        for ty in scope.locals.values() {
            Self::collect_positional_param_refs(ty, &mut outer_refs);
        }
        let shifted: Vec<Type> = (0..=outer_refs.iter().copied().max().unwrap_or(0))
            .map(|index| Type::ParamRef(shift + index))
            .collect();
        let mut block_scope = scope.fork_for_block();
        block_scope.return_types.clear();
        block_scope.singleton_dispatch = false;
        block_scope.method_name = None;
        for (name, ty) in scope.locals.iter() {
            block_scope.set(name, Self::substitute_param_refs(ty, &shifted));
        }
        for (index, param_name) in param_names.iter().enumerate() {
            block_scope.set(param_name, Type::ParamRef(index));
        }
        let saved = self.suspend_source_observations();
        let saved_template = std::mem::replace(&mut self.inferring_macro_template, true);
        let return_type = match block.body() {
            Some(body) => {
                let value =
                    self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope);
                let mut exits = std::mem::take(&mut block_scope.return_types);
                exits.push(value);
                Self::merge_reachable_types(exits)
            }
            None => Type::Nil,
        };
        self.inferring_macro_template = saved_template;
        self.resume_source_observations(saved);
        let params = param_names
            .into_iter()
            .map(|name| ParamInfo {
                name,
                kind: ParamKind::Required,
                default_type: None,
            })
            .collect();
        self.registry.record_define_method_macro(
            class_name,
            DefineMethodMacro {
                owner: Sym::new(class_name),
                class_method: Sym::new(class_method),
                name,
                params,
                return_type,
            },
        );
    }

    pub(in crate::inference) fn top_level_define_method_offsets(
        def_node: &ruby_prism::DefNode<'_>,
    ) -> Vec<usize> {
        def_node
            .body()
            .and_then(|body| body.as_statements_node())
            .map(|statements| {
                statements
                    .body()
                    .iter()
                    .filter_map(|statement| statement.as_call_node())
                    .filter(|call| {
                        call.receiver().is_none() && call.name().as_slice() == b"define_method"
                    })
                    .map(|call| call.location().start_offset())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn macro_name_parts(node: &Node<'_>, scope: &Scope) -> Option<Vec<MacroNamePart>> {
        let from_value = |node: &Node<'_>| -> Option<MacroNamePart> {
            if let Some(name) = Self::extract_symbol_literal_name(node) {
                return Some(MacroNamePart::Literal(name));
            }
            let read = node.as_local_variable_read_node()?;
            match scope.get(&String::from_utf8_lossy(read.name().as_slice()))? {
                Type::ParamRef(index) => Some(MacroNamePart::Arg(*index)),
                ty => TypeRegistry::literal_name_text(ty).map(MacroNamePart::Literal),
            }
        };
        let parts = match node {
            Node::InterpolatedStringNode { .. } => node.as_interpolated_string_node()?.parts(),
            Node::InterpolatedSymbolNode { .. } => node.as_interpolated_symbol_node()?.parts(),
            _ => return from_value(node).map(|part| vec![part]),
        };
        parts
            .iter()
            .map(|part| {
                if let Some(text) = part.as_string_node() {
                    return Some(MacroNamePart::Literal(
                        String::from_utf8_lossy(text.unescaped()).to_string(),
                    ));
                }
                let embedded = part.as_embedded_statements_node()?;
                let mut statements = embedded.statements()?.body().iter();
                match (statements.next(), statements.next()) {
                    (Some(value), None) => from_value(&value),
                    _ => None,
                }
            })
            .collect()
    }

    /// A class-body call of a class method with `define_method` templates defines each
    /// method on this class, named from the literal arguments.
    pub(in crate::inference) fn expand_define_method_macros(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if scope.method_name.is_some() || call_node.block().is_some() {
            return;
        }
        let class_method = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        let templates = self
            .registry
            .define_method_macros_for(class_name, &class_method);
        if templates.is_empty() {
            return;
        }
        let (arg_types, keyword_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 0);
        if !keyword_types.is_empty() {
            return;
        }
        let loc = offset_to_location(parse_result.source(), call_node.location().start_offset());
        for template in templates {
            let Some(mut method) =
                TypeRegistry::expand_define_method_macro(&template, class_name, &arg_types)
            else {
                continue;
            };
            if self
                .registry
                .lookup_method_def(class_name, method.name.as_str(), false)
                .is_some()
            {
                continue;
            }
            method.loc = Some(loc);
            self.registry.add_method_def(class_name, method);
        }
    }
}
