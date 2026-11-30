//! Singleton methods defined on locals.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn register_local_singleton_method(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(receiver) = def_node.receiver() else {
            return;
        };
        let Some(receiver) = receiver.as_local_variable_read_node() else {
            return;
        };
        let receiver_name = String::from_utf8_lossy(receiver.name().as_slice()).to_string();
        let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let (_, param_infos) = self.collect_param_info(def_node, class_name, parse_result);
        let mut method_scope = Scope {
            method_name: Some(method_name.clone()),
            method_context_singleton_dispatch: match scope.get(&receiver_name) {
                Some(Type::Singleton(owner)) if owner.as_str() == class_name => Some(true),
                _ => None,
            },
            self_override: scope.get(&receiver_name).cloned(),
            active_refinements: scope.active_refinements.clone(),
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
                            Type::Array(Some(Box::new(Type::ParamRef(positional_index)))),
                        );
                    }
                    positional_index += 1;
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    if !param.name.is_empty() {
                        method_scope.set(&param.name, Type::KeywordParamRef(Sym::new(&param.name)));
                    }
                }
                ParamKind::DoubleRest | ParamKind::Block => {}
            }
        }
        let raw_return_type = def_node
            .body()
            .map(|body| {
                self.infer_body_return_type(class_name, &body, parse_result, &mut method_scope)
            })
            .unwrap_or(Type::Nil);
        scope.set_local_singleton_method(
            &receiver_name,
            &method_name,
            LocalSingletonMethod {
                param_infos,
                raw_return_type,
            },
        );
    }

    pub(in crate::inference) fn register_local_singleton_iterator_override(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(receiver) = call_node
            .receiver()
            .and_then(|receiver| receiver.as_local_variable_read_node())
        else {
            return;
        };
        let Some(first_arg) = call_node
            .arguments()
            .and_then(|arguments| arguments.arguments().iter().next())
        else {
            return;
        };

        fn append_literal_names(ty: &Type, names: &mut Vec<String>) {
            match ty {
                Type::LiteralSymbol(name) => names.push(name.to_string()),
                Type::LiteralString(name) => names.push(name.clone()),
                Type::Union(types) => {
                    for ty in types {
                        append_literal_names(ty, names);
                    }
                }
                _ => {}
            }
        }

        let name_type = self.infer_node_type(class_name, &first_arg, parse_result, scope);
        let mut method_names = Vec::new();
        append_literal_names(&name_type, &mut method_names);
        if method_names.is_empty() {
            method_names
                .extend(["each", "each_key", "each_value", "each_pair"].map(str::to_string));
        }

        let receiver_name = String::from_utf8_lossy(receiver.name().as_slice()).to_string();
        for method_name in method_names {
            if matches!(
                method_name.as_str(),
                "each" | "each_key" | "each_value" | "each_pair"
            ) {
                scope.set_local_singleton_method(
                    &receiver_name,
                    &method_name,
                    LocalSingletonMethod {
                        param_infos: Vec::new(),
                        raw_return_type: Type::Untyped,
                    },
                );
            }
        }
    }

    pub(in crate::inference) fn resolve_local_singleton_method_call(
        &mut self,
        class_name: &str,
        receiver: &Node<'_>,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let receiver = receiver.as_local_variable_read_node()?;
        let receiver_name = String::from_utf8_lossy(receiver.name().as_slice()).to_string();
        let method_name = String::from_utf8_lossy(call_node.name().as_slice()).to_string();
        let method = scope
            .local_singleton_method(&receiver_name, &method_name)?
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
}
