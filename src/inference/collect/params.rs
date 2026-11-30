//! Parameter information of method definitions.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn collect_param_info(
        &mut self,
        def_node: &ruby_prism::DefNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
    ) -> (Vec<String>, Vec<ParamInfo>) {
        self.collect_parameters_info(
            def_node.parameters(),
            class_name,
            parse_result,
            &mut Scope::default(),
        )
    }

    /// Binds each positional parameter to its `ParamRef` in `scope`, so later defaults see it.
    pub(in crate::inference) fn collect_parameters_info(
        &mut self,
        params: Option<ruby_prism::ParametersNode<'_>>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) -> (Vec<String>, Vec<ParamInfo>) {
        let mut names = Vec::new();
        let mut infos = Vec::new();
        let mut positional_idx = 0;

        if let Some(params) = params {
            for param in params.requireds().iter() {
                if let Node::RequiredParameterNode { .. } = &param {
                    let req = param
                        .as_required_parameter_node()
                        .expect("must be RequiredParameterNode");
                    let name = String::from_utf8_lossy(req.name().as_slice()).to_string();
                    names.push(name.clone());
                    infos.push(ParamInfo {
                        name,
                        kind: ParamKind::Required,
                        default_type: None,
                    });
                    scope.set(&names[names.len() - 1], Type::ParamRef(positional_idx));
                    positional_idx += 1;
                } else if let Node::MultiTargetNode { .. } = &param {
                    names.push(String::new());
                    infos.push(ParamInfo {
                        name: String::new(),
                        kind: ParamKind::Required,
                        default_type: None,
                    });
                    positional_idx += 1;
                }
            }
            for param in params.optionals().iter() {
                if let Node::OptionalParameterNode { .. } = &param {
                    let opt = param
                        .as_optional_parameter_node()
                        .expect("must be OptionalParameterNode");
                    let name = String::from_utf8_lossy(opt.name().as_slice()).to_string();
                    let default_type = self.infer_param_default_type(
                        class_name,
                        &opt.value(),
                        parse_result,
                        scope,
                    );
                    names.push(name.clone());
                    infos.push(ParamInfo {
                        name,
                        kind: ParamKind::Optional,
                        default_type: Some(default_type),
                    });
                    scope.set(&names[names.len() - 1], Type::ParamRef(positional_idx));
                    positional_idx += 1;
                }
            }
            if let Some(rest) = params.rest()
                && let Node::RestParameterNode { .. } = &rest
            {
                let rest_node = rest
                    .as_rest_parameter_node()
                    .expect("must be RestParameterNode");
                let name = rest_node
                    .name()
                    .map(|name| String::from_utf8_lossy(name.as_slice()).to_string())
                    .or_else(|| self.supports_anonymous_rest_params().then(String::new));
                if let Some(name) = name {
                    names.push(name.clone());
                    infos.push(ParamInfo {
                        name,
                        kind: ParamKind::Rest,
                        default_type: None,
                    });
                    scope.set(&names[names.len() - 1], Type::ParamRef(positional_idx));
                    positional_idx += 1;
                }
            } else if params
                .rest()
                .is_some_and(|rest| matches!(rest, Node::ImplicitRestNode { .. }))
            {
                // A block's trailing comma (`|a,|`) drops extra arguments like an anonymous rest.
                names.push(String::new());
                infos.push(ParamInfo {
                    name: String::new(),
                    kind: ParamKind::Rest,
                    default_type: None,
                });
                positional_idx += 1;
            }
            for param in params.posts().iter() {
                if let Node::RequiredParameterNode { .. } = &param {
                    let req = param
                        .as_required_parameter_node()
                        .expect("must be RequiredParameterNode");
                    let name = String::from_utf8_lossy(req.name().as_slice()).to_string();
                    names.push(name.clone());
                    infos.push(ParamInfo {
                        name,
                        kind: ParamKind::Required,
                        default_type: None,
                    });
                    scope.set(&names[names.len() - 1], Type::ParamRef(positional_idx));
                    positional_idx += 1;
                }
            }
            for param in params.keywords().iter() {
                match &param {
                    Node::RequiredKeywordParameterNode { .. } => {
                        let kw = param
                            .as_required_keyword_parameter_node()
                            .expect("must be RequiredKeywordParameterNode");
                        let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                        names.push(name.clone());
                        infos.push(ParamInfo {
                            name,
                            kind: ParamKind::KeywordRequired,
                            default_type: None,
                        });
                    }
                    Node::OptionalKeywordParameterNode { .. } => {
                        let kw = param
                            .as_optional_keyword_parameter_node()
                            .expect("must be OptionalKeywordParameterNode");
                        let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                        let default_type = self.infer_param_default_type(
                            class_name,
                            &kw.value(),
                            parse_result,
                            scope,
                        );
                        names.push(name.clone());
                        infos.push(ParamInfo {
                            name,
                            kind: ParamKind::KeywordOptional,
                            default_type: Some(default_type),
                        });
                    }
                    _ => {}
                }
            }
            if let Some(kw_rest) = params.keyword_rest() {
                match &kw_rest {
                    Node::KeywordRestParameterNode { .. } => {
                        let kw_rest_node = kw_rest
                            .as_keyword_rest_parameter_node()
                            .expect("must be KeywordRestParameterNode");
                        let name = kw_rest_node
                            .name()
                            .map(|name| String::from_utf8_lossy(name.as_slice()).to_string())
                            .or_else(|| self.supports_anonymous_rest_params().then(String::new));
                        if let Some(name) = name {
                            names.push(name.clone());
                            infos.push(ParamInfo {
                                name,
                                kind: ParamKind::DoubleRest,
                                default_type: None,
                            });
                        }
                    }
                    Node::ForwardingParameterNode { .. } if self.supports_forwarding_syntax() => {
                        names.push(String::new());
                        infos.push(ParamInfo {
                            name: String::new(),
                            kind: ParamKind::Rest,
                            default_type: None,
                        });
                        names.push(String::new());
                        infos.push(ParamInfo {
                            name: String::new(),
                            kind: ParamKind::DoubleRest,
                            default_type: None,
                        });
                        names.push("block".to_string());
                        infos.push(ParamInfo {
                            name: "block".to_string(),
                            kind: ParamKind::Block,
                            default_type: None,
                        });
                    }
                    _ => {}
                }
            }
            if let Some(block) = params
                .block()
                .and_then(|node| node.as_block_parameter_node())
            {
                let name = block
                    .name()
                    .map(|name| String::from_utf8_lossy(name.as_slice()).to_string())
                    .or_else(|| {
                        self.supports_anonymous_block_forwarding()
                            .then(|| "block".to_string())
                    });
                let Some(name) = name else {
                    return (names, infos);
                };
                names.push(name.clone());
                infos.push(ParamInfo {
                    name,
                    kind: ParamKind::Block,
                    default_type: None,
                });
            }
        }
        (names, infos)
    }
}
