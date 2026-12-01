//! Collecting method definitions and their signatures.

use crate::inference::*;

fn def_origin(rbs_inline_annotated: bool, sig_annotated: bool) -> MethodOrigin {
    if rbs_inline_annotated {
        MethodOrigin::RbsInline
    } else if sig_annotated {
        MethodOrigin::SorbetSig
    } else {
        MethodOrigin::RubySource
    }
}

impl<'a> InferenceEngine<'a> {
    fn def_body_is_single_ivar_read(def_node: &ruby_prism::DefNode<'_>) -> bool {
        let Some(body) = def_node.body() else {
            return false;
        };
        if matches!(body, Node::InstanceVariableReadNode { .. }) {
            return true;
        }
        let Some(statements) = body.as_statements_node() else {
            return false;
        };
        let mut iter = statements.body().iter();
        let Some(first) = iter.next() else {
            return false;
        };
        if iter.next().is_some() {
            return false;
        }
        matches!(first, Node::InstanceVariableReadNode { .. })
    }

    fn def_body_returns_only_bare_new(def_node: &ruby_prism::DefNode<'_>) -> bool {
        let Some(body) = def_node.body() else {
            return false;
        };
        let Some(statements) = body.as_statements_node() else {
            return false;
        };
        let mut iter = statements.body().iter();
        let Some(first) = iter.next() else {
            return false;
        };
        if iter.next().is_some() {
            return false;
        }
        if let Node::ReturnNode { .. } = &first {
            let ret = first.as_return_node().expect("must be ReturnNode");
            let Some(args) = ret.arguments() else {
                return false;
            };
            let mut arg_iter = args.arguments().iter();
            let Some(arg) = arg_iter.next() else {
                return false;
            };
            if arg_iter.next().is_some() {
                return false;
            }
            return Self::is_bare_new_call(&arg);
        }
        Self::is_bare_new_call(&first)
    }

    fn is_bare_new_call(node: &Node<'_>) -> bool {
        let Some(call) = node.as_call_node() else {
            return false;
        };
        if call.name().as_slice() != b"new" {
            return false;
        }
        match call.receiver() {
            None => true,
            Some(recv) => matches!(recv, Node::SelfNode { .. }),
        }
    }

    pub(in crate::inference) fn collect_method_def(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        sig_sources: Option<Vec<String>>,
    ) {
        self.collect_method_def_with_singleton(
            class_name,
            node,
            parse_result,
            comments,
            MethodCollectionOptions {
                sig_sources,
                annotation_anchor_offset: None,
                force_singleton: false,
                singleton_class_constants: false,
                cvar_owner: None,
            },
        );
    }

    pub(in crate::inference) fn visibility_symbol_arguments(
        call_node: &ruby_prism::CallNode<'_>,
    ) -> Vec<String> {
        let mut names = Vec::new();
        let Some(args) = call_node.arguments() else {
            return names;
        };
        for arg in args.arguments().iter() {
            match &arg {
                Node::SymbolNode { .. } => {
                    let sym = arg.as_symbol_node().expect("must be SymbolNode");
                    names.push(String::from_utf8_lossy(sym.unescaped()).to_string());
                }
                Node::StringNode { .. } => {
                    let string = arg.as_string_node().expect("must be StringNode");
                    names.push(String::from_utf8_lossy(string.unescaped()).to_string());
                }
                Node::ArrayNode { .. } => {
                    let array = arg.as_array_node().expect("must be ArrayNode");
                    for elem in array.elements().iter() {
                        match &elem {
                            Node::SymbolNode { .. } => {
                                let sym = elem.as_symbol_node().expect("must be SymbolNode");
                                names.push(String::from_utf8_lossy(sym.unescaped()).to_string());
                            }
                            Node::StringNode { .. } => {
                                let string = elem.as_string_node().expect("must be StringNode");
                                names.push(String::from_utf8_lossy(string.unescaped()).to_string());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        names
    }

    pub(in crate::inference) fn apply_attr_visibility(
        &mut self,
        class_name: &str,
        attr_call: &ruby_prism::CallNode<'_>,
        generate_reader: bool,
        generate_writer: bool,
        is_singleton: bool,
        visibility: Option<Visibility>,
    ) {
        for name in Self::visibility_symbol_arguments(attr_call) {
            if generate_reader {
                self.registry
                    .set_method_visibility(class_name, &name, is_singleton, visibility);
            }
            if generate_writer {
                self.registry.set_method_visibility(
                    class_name,
                    &format!("{name}="),
                    is_singleton,
                    visibility,
                );
            }
        }
    }

    pub(in crate::inference) fn wrapped_method_def_argument<'b>(
        call_node: &ruby_prism::CallNode<'b>,
    ) -> Option<Node<'b>> {
        let args = call_node.arguments()?;
        let mut arguments = args.arguments().iter();
        let wrapped = arguments.next()?;
        if arguments.next().is_some() || !matches!(wrapped, Node::DefNode { .. }) {
            return None;
        }
        Some(wrapped)
    }

    fn wrapped_call_argument<'b>(call_node: &ruby_prism::CallNode<'b>) -> Option<Node<'b>> {
        let args = call_node.arguments()?;
        let mut arguments = args.arguments().iter();
        let wrapped = arguments.next()?;
        if arguments.next().is_some() || !matches!(wrapped, Node::CallNode { .. }) {
            return None;
        }
        Some(wrapped)
    }

    pub(in crate::inference) fn collect_wrapped_class_body_call(
        &mut self,
        class_name: &str,
        wrapper_method_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        in_singleton_class: bool,
    ) -> bool {
        let Some(wrapped) = Self::wrapped_call_argument(call_node) else {
            return false;
        };
        let wrapped_call = wrapped.as_call_node().expect("must be CallNode");
        let wrapped_method_name = String::from_utf8_lossy(wrapped_call.name().as_slice());

        if matches!(wrapper_method_name, "private" | "protected" | "public") {
            let wrapper_visibility = match wrapper_method_name {
                "private" => Some(Visibility::Private),
                "protected" => Some(Visibility::Protected),
                _ => None,
            };
            match wrapped_method_name.as_ref() {
                "attr_reader" | "attr_accessor" => {
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        true,
                        wrapped_method_name == "attr_accessor",
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        true,
                        wrapped_method_name == "attr_accessor",
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "attr_writer" => {
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        false,
                        true,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        false,
                        true,
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "attr" => {
                    let generate_writer = Self::attr_generates_writer(&wrapped_call);
                    self.collect_attr_methods(
                        class_name,
                        &wrapped_call,
                        true,
                        generate_writer,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    self.apply_attr_visibility(
                        class_name,
                        &wrapped_call,
                        true,
                        generate_writer,
                        in_singleton_class,
                        wrapper_visibility,
                    );
                    true
                }
                "define_method" => {
                    self.collect_define_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        comments,
                        in_singleton_class,
                    );
                    true
                }
                "alias_method" => {
                    self.collect_alias_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        in_singleton_class,
                    );
                    true
                }
                _ => false,
            }
        } else if wrapper_method_name == "module_function"
            && !in_singleton_class
            && self.current_scope_is_module(class_name)
        {
            match wrapped_method_name.as_ref() {
                "define_method" => {
                    let Some(defined_names) = self.define_method_static_names(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        &Scope::default(),
                    ) else {
                        return false;
                    };
                    self.collect_define_method(
                        class_name,
                        &wrapped_call,
                        parse_result,
                        comments,
                        false,
                    );
                    for defined_name in defined_names {
                        self.mirror_instance_method_as_singleton(class_name, &defined_name);
                    }
                    true
                }
                "alias_method" => {
                    let method_names = Self::extract_symbol_args(&wrapped_call);
                    let Some(new_name) = method_names.first() else {
                        return false;
                    };
                    self.collect_alias_method(class_name, &wrapped_call, parse_result, false);
                    self.mirror_instance_method_as_singleton(class_name, new_name);
                    true
                }
                _ => false,
            }
        } else {
            false
        }
    }

    /// A `def` run inside a method body defines its method on the class that lexically
    /// encloses the outer `def`.
    pub(in crate::inference) fn collect_nested_method_defs(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        in_singleton_class: bool,
    ) {
        struct NestedDefs<'pr>(Vec<Node<'pr>>);
        impl<'pr> ruby_prism::Visit<'pr> for NestedDefs<'pr> {
            fn visit_def_node(&mut self, node: &ruby_prism::DefNode<'pr>) {
                if node.receiver().is_none() {
                    self.0.push(node.as_node());
                }
            }
            fn visit_block_node(&mut self, _node: &ruby_prism::BlockNode<'pr>) {}
            fn visit_lambda_node(&mut self, _node: &ruby_prism::LambdaNode<'pr>) {}
            fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}
            fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}
            fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}
        }
        let Some(body) = def_node.body() else {
            return;
        };
        let mut nested = NestedDefs(Vec::new());
        ruby_prism::Visit::visit(&mut nested, &body);
        for node in nested.0 {
            self.collect_method_def_with_singleton(
                class_name,
                &node,
                parse_result,
                comments,
                MethodCollectionOptions {
                    sig_sources: None,
                    annotation_anchor_offset: None,
                    force_singleton: in_singleton_class,
                    singleton_class_constants: in_singleton_class,
                    cvar_owner: None,
                },
            );
            let nested_def = node.as_def_node().expect("must be DefNode");
            self.collect_nested_method_defs(
                class_name,
                &nested_def,
                parse_result,
                comments,
                in_singleton_class,
            );
        }
    }

    pub(in crate::inference) fn collect_method_def_with_singleton(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
        options: MethodCollectionOptions,
    ) {
        self.registry.mark_user_defined(class_name);
        let def_node = node.as_def_node().expect("must be DefNode");
        let MethodCollectionOptions {
            sig_sources,
            annotation_anchor_offset,
            force_singleton,
            singleton_class_constants,
            cvar_owner,
        } = options;
        let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let method_loc =
            offset_to_location(parse_result.source(), def_node.location().start_offset());
        let is_singleton = force_singleton
            || def_node
                .receiver()
                .is_some_and(|r| matches!(r, Node::SelfNode { .. }));
        self.registry
            .rebind_aliases_before_redefinition(class_name, &method_name, is_singleton);

        let def_start_offset = def_node.location().start_offset();
        let body_ctx = MethodBodyContext {
            lexical_parents: self.lexical_parent_stack.clone(),
            lexical_skipped_scopes: self.lexical_skipped_scopes.clone(),
            singleton_constants_owner: singleton_class_constants.then(|| class_name.to_string()),
            cvar_owner: cvar_owner.clone(),
        };
        self.method_body_contexts
            .insert(def_start_offset, body_ctx.clone());
        let saved_ctx = self.enter_method_body_context(body_ctx);

        let (_, param_infos) = self.collect_param_info(&def_node, class_name, parse_result);
        if is_singleton {
            self.registry.record_macro_forwarded_params(
                class_name,
                &method_name,
                macro_forwarding::forwarded_macro_params(&def_node, &param_infos),
            );
        }
        self.collect_method_body_surface(
            class_name,
            &method_name,
            is_singleton,
            &def_node,
            parse_result,
        );

        // Record hand-written bare ivar readers (no args, body is just reading a single `@ivar`) into the cold set. This is so they qualify for the pure-reader exception in self fact narrowing; it doesn't participate in render's return type resolution (independent of the attr_ivar channel).
        self.record_self_writes(class_name, &method_name, is_singleton, &def_node);
        if param_infos.is_empty() && Self::def_body_is_single_ivar_read(&def_node) {
            self.registry
                .mark_bare_ivar_reader(class_name, &method_name, is_singleton);
        }

        let annotation_anchor_offset = annotation_anchor_offset.unwrap_or(def_start_offset);
        let sorbet_modifier_comments = find_sorbet_modifier_comments(
            comments,
            annotation_anchor_offset,
            parse_result.source(),
        );

        let (rbs_lines, rbs_inline_annotated, sig_annotated): (Vec<String>, bool, bool) =
            if let Some(lines) =
                find_method_annotations(comments, annotation_anchor_offset, parse_result.source())
            {
                (lines, true, false)
            } else if let Some(ref sig_srcs) = sig_sources {
                let block_param_index = param_infos
                    .iter()
                    .position(|info| info.kind == ParamKind::Block);
                (
                    sig_sources_to_rbs_lines(sig_srcs, block_param_index),
                    false,
                    true,
                )
            } else {
                (Vec::new(), false, false)
            };

        let mut all_method_types: Vec<rbs_ir::MethodType> = Vec::new();
        let mut first_shorthand: Option<RbsShorthandResult> = None;
        let mut return_annotation: Option<Type> = None;
        let mut rbs_param_annotation_lines: Vec<RbsParamAnnotation> = Vec::new();
        if !rbs_lines.is_empty() {
            for rbs in &rbs_lines {
                if let Some(shorthand) = parse_rbs_shorthand_with_aliases(
                    rbs,
                    self.registry.type_aliases(),
                    Some(class_name),
                ) {
                    all_method_types.extend(shorthand.method_types.clone());
                    if first_shorthand.is_none() {
                        first_shorthand = Some(shorthand);
                    }
                } else if return_annotation.is_none() {
                    return_annotation = parse_rbs_return_annotation_with_aliases(
                        rbs,
                        self.registry.type_aliases(),
                        Some(class_name),
                    );
                }
                if let Some(annotation) = parse_rbs_param_annotation_with_aliases(
                    rbs,
                    self.registry.type_aliases(),
                    Some(class_name),
                ) {
                    rbs_param_annotation_lines.push(annotation);
                }
            }
        }
        if return_annotation.is_none() {
            return_annotation = self.rbs_inline_return_annotation_for_def_header(
                def_start_offset,
                parse_result.source(),
                class_name,
            );
        }
        let class_type_params: Vec<Sym> = self
            .registry
            .get_class_type_params(class_name)
            .iter()
            .map(Sym::new)
            .collect();
        if !class_type_params.is_empty() {
            for method_type in &mut all_method_types {
                *method_type = method_type.with_type_variables(&class_type_params);
            }
        }
        let mut rbs_param_annotations =
            Self::rbs_param_annotation_indices(&param_infos, &rbs_param_annotation_lines);
        for (_, annotation) in &mut rbs_param_annotations {
            annotation.ty = self.resolve_scoped_annotation_type(class_name, &annotation.ty);
        }
        let rbs_block_meta = Self::rbs_block_meta_from_param_annotations(&rbs_param_annotations);
        let has_rbs_param_annotations = !rbs_param_annotations.is_empty();
        let explicit_return_contract = first_shorthand
            .as_ref()
            .map(|shorthand| shorthand.return_type.clone())
            .or_else(|| return_annotation.clone());

        if !rbs_lines.is_empty() || return_annotation.is_some() || has_rbs_param_annotations {
            if let Some(shorthand) = first_shorthand {
                let mut method_def = MethodDef {
                    name: Sym::new(&method_name),
                    param_infos,
                    raw_return_type: shorthand.return_type,
                    sorbet_modifier_comments: sorbet_modifier_comments.clone(),
                    rbs_annotated: rbs_inline_annotated,
                    origin: def_origin(rbs_inline_annotated, sig_annotated),
                    attr_ivar: None,
                    is_singleton,
                    rbs_method_types: std::sync::Arc::new(all_method_types),
                    extra_overloads: Vec::new(),
                    loc: Some(method_loc),
                };

                for (i, (ty, _kind)) in shorthand.param_types.into_iter().enumerate() {
                    if method_def.param_name_at(i).is_some() {
                        self.set_scoped_annotated_param_type(
                            class_name,
                            &method_def.name,
                            method_def.is_singleton,
                            i,
                            ty,
                        );
                    }
                }
                if let Some(block_ty) = shorthand.block_type {
                    for (i, pi) in method_def.param_infos.iter().enumerate() {
                        if pi.kind == ParamKind::Block {
                            self.set_scoped_annotated_param_type(
                                class_name,
                                &method_def.name,
                                method_def.is_singleton,
                                i,
                                block_ty.clone(),
                            );
                            break;
                        }
                    }
                }
                self.record_rbs_param_annotations(
                    class_name,
                    &method_def.name,
                    method_def.is_singleton,
                    &rbs_param_annotations,
                );
                if let Some(meta) = rbs_block_meta.clone() {
                    self.registry.set_method_block_meta(
                        class_name,
                        &method_name,
                        is_singleton,
                        meta,
                    );
                }

                let proxy_param_infos = method_def.param_infos.clone();
                self.collect_plain_mixin_hook_mixins(
                    class_name,
                    &method_name,
                    is_singleton,
                    &def_node,
                    parse_result,
                    &method_def.param_infos,
                );
                self.resolve_scoped_annotated_return_type(class_name, &mut method_def);
                self.registry.add_method_def_with_file_path(
                    class_name,
                    method_def,
                    if class_name == "Object" {
                        self.file_path.as_deref()
                    } else {
                        None
                    },
                );
                let declared_returns = explicit_return_contract.as_ref().map(|fallback| {
                    self.declared_method_return_types(
                        class_name,
                        &method_name,
                        is_singleton,
                        fallback,
                    )
                });
                self.record_annotated_method_param_hover_snapshots(
                    class_name,
                    &method_name,
                    &def_node,
                    parse_result,
                    is_singleton,
                );
                self.record_method_definition_hover_snapshot(
                    class_name,
                    &method_name,
                    parse_result.source(),
                    def_node.location().start_offset(),
                    is_singleton,
                );
                if let Some(body) = def_node.body() {
                    let actual = self.record_annotated_method_body_hover_snapshots(
                        class_name,
                        &method_name,
                        is_singleton,
                        &proxy_param_infos,
                        &body,
                        parse_result,
                    );
                    self.record_method_return_site(
                        class_name,
                        &method_name,
                        is_singleton,
                        &body,
                        actual,
                        declared_returns,
                    );
                }
                if !is_singleton {
                    self.register_mailer_action_proxy(
                        class_name,
                        &method_name,
                        &proxy_param_infos,
                        method_loc,
                    );
                }
                self.enter_method_body_context(saved_ctx.clone());
                return;
            }

            if let Some(return_type) = return_annotation {
                let mut method_def = MethodDef {
                    name: Sym::new(&method_name),
                    param_infos,
                    raw_return_type: return_type,
                    sorbet_modifier_comments: sorbet_modifier_comments.clone(),
                    rbs_annotated: rbs_inline_annotated || has_rbs_param_annotations,
                    origin: def_origin(
                        rbs_inline_annotated || has_rbs_param_annotations,
                        sig_annotated,
                    ),
                    attr_ivar: None,
                    is_singleton,
                    rbs_method_types: Default::default(),
                    extra_overloads: Vec::new(),
                    loc: Some(method_loc),
                };
                self.record_rbs_param_annotations(
                    class_name,
                    &method_def.name,
                    method_def.is_singleton,
                    &rbs_param_annotations,
                );
                if let Some(meta) = rbs_block_meta.clone() {
                    self.registry.set_method_block_meta(
                        class_name,
                        &method_name,
                        is_singleton,
                        meta,
                    );
                }

                let proxy_param_infos = method_def.param_infos.clone();
                self.collect_plain_mixin_hook_mixins(
                    class_name,
                    &method_name,
                    is_singleton,
                    &def_node,
                    parse_result,
                    &method_def.param_infos,
                );
                self.resolve_scoped_annotated_return_type(class_name, &mut method_def);
                self.registry.add_method_def_with_file_path(
                    class_name,
                    method_def,
                    if class_name == "Object" {
                        self.file_path.as_deref()
                    } else {
                        None
                    },
                );
                let declared_returns = explicit_return_contract.as_ref().map(|fallback| {
                    self.declared_method_return_types(
                        class_name,
                        &method_name,
                        is_singleton,
                        fallback,
                    )
                });
                self.record_annotated_method_param_hover_snapshots(
                    class_name,
                    &method_name,
                    &def_node,
                    parse_result,
                    is_singleton,
                );
                self.record_method_definition_hover_snapshot(
                    class_name,
                    &method_name,
                    parse_result.source(),
                    def_node.location().start_offset(),
                    is_singleton,
                );
                if let Some(body) = def_node.body() {
                    let actual = self.record_annotated_method_body_hover_snapshots(
                        class_name,
                        &method_name,
                        is_singleton,
                        &proxy_param_infos,
                        &body,
                        parse_result,
                    );
                    self.record_method_return_site(
                        class_name,
                        &method_name,
                        is_singleton,
                        &body,
                        actual,
                        declared_returns,
                    );
                }
                if !is_singleton {
                    self.register_mailer_action_proxy(
                        class_name,
                        &method_name,
                        &proxy_param_infos,
                        method_loc,
                    );
                }
                self.enter_method_body_context(saved_ctx.clone());
                return;
            }
        }

        let positional_count = param_infos
            .iter()
            .filter(|pi| {
                matches!(
                    pi.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .count();

        let mut scope = Scope {
            method_name: Some(method_name.clone()),
            singleton_dispatch: is_singleton,
            method_context_singleton_dispatch: Some(is_singleton),
            ..Default::default()
        };
        scope.active_refinements = self.active_refinement_set_at(def_start_offset);
        let param_definition_locations =
            Self::method_param_definition_locations(&def_node, parse_result.source(), method_loc);
        let mut pos_idx = 0;
        for pi in &param_infos {
            match pi.kind {
                ParamKind::Required | ParamKind::Optional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::ParamRef(pos_idx));
                    }
                    pos_idx += 1;
                }
                ParamKind::Rest => {
                    if !pi.name.is_empty() {
                        scope.set(
                            &pi.name,
                            Type::Array(Some(Box::new(Type::ParamRef(pos_idx)))),
                        );
                    } else {
                        scope.forwarding_rest = Some(Box::new(Type::ParamRef(pos_idx)));
                    }
                    pos_idx += 1;
                }
                ParamKind::DoubleRest if pi.name.is_empty() => {
                    scope.forwarding_kw = Some(Type::Untyped);
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::KeywordParamRef(Sym::new(&pi.name)));
                    }
                }
                ParamKind::DoubleRest => {
                    if !pi.name.is_empty() {
                        scope.set(
                            &pi.name,
                            Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(Type::Untyped))),
                        );
                    }
                }
                ParamKind::Block => {
                    if !pi.name.is_empty() {
                        scope.set(
                            &pi.name,
                            Type::proc_untyped_params(Type::BlockReturnRef, 0, false, None),
                        );
                        scope.current_block_param_name = Some(pi.name.clone());
                    }
                }
            }
        }
        if let Some(params) = def_node.parameters() {
            for (i, param) in params.requireds().iter().enumerate() {
                if let Node::MultiTargetNode { .. } = &param {
                    Self::bind_destructured_param_target(&param, Type::ParamRef(i), &mut scope);
                }
            }
        }
        Self::apply_rbs_param_annotations_to_scope(
            &mut scope,
            &param_infos,
            &rbs_param_annotations,
        );
        if !is_singleton {
            self.seed_action_guard_facts(class_name, &method_name, &mut scope);
        }
        for (name, loc) in param_definition_locations {
            if scope.get(&name).is_some() {
                scope.set_definition(&name, loc);
            }
        }
        self.record_method_param_hover_snapshots(
            class_name,
            &method_name,
            &def_node,
            parse_result,
            is_singleton,
        );
        self.record_method_default_value_hover_snapshots(
            class_name,
            &method_name,
            &def_node,
            parse_result,
            &scope,
        );

        let has_body_scan_summary = def_node.body().is_some_and(|body| {
            let start = body.location().start_offset();
            let end = body.location().end_offset();
            let has_yield =
                Self::source_slice_may_contain(parse_result.source(), start, end, b"yield");
            let has_named_block = scope
                .current_block_param_name
                .as_deref()
                .is_some_and(|name| {
                    Self::source_slice_may_contain(
                        parse_result.source(),
                        start,
                        end,
                        name.as_bytes(),
                    )
                });
            has_yield || has_named_block
        });
        let saved_active_loop_entry_scopes = std::mem::replace(
            &mut self.active_loop_entry_scopes,
            has_body_scan_summary.then(HashMap::new),
        );

        let saved_suppress_call_sites = self.suppress_body_call_sites;
        if self.defer_unresolved_body_call_sites && !param_infos.is_empty() {
            self.suppress_body_call_sites = true;
        }
        let saved_active_method_body = std::mem::replace(
            &mut self.active_method_body,
            (self.defer_unresolved_body_call_sites || self.track_deferred_block_receiver_bodies)
                .then(ActiveMethodBody::default),
        );
        self.registry.begin_method_body(class_name, &method_name);
        let saved_proc_param_calls = self.proc_param_calls.replace(Vec::new());
        let unconditional_define_methods = if is_singleton {
            Self::top_level_define_method_offsets(&def_node)
        } else {
            Vec::new()
        };
        let saved_macro_offsets = std::mem::replace(
            &mut self.macro_define_method_offsets,
            unconditional_define_methods,
        );
        let saved_late_block_forwards = std::mem::take(&mut self.late_block_forwards);
        let mut blockless_return = None;
        let replay_return = self.replay_skipped_body_return(
            class_name,
            &method_name,
            is_singleton,
            def_node.location().start_offset(),
        );
        let return_is_replay_placeholder = replay_return.is_some();
        let mut return_type = if let Some(first_pass) = replay_return {
            first_pass
        } else if method_name == "initialize" {
            if let Some(body) = def_node.body() {
                self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
            }
            Type::Void
        } else if let Some(body) = def_node.body() {
            let saved_capture = self
                .blockless_return_capture
                .replace((body.location().start_offset(), None));
            let implicit_return =
                self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
            blockless_return = std::mem::replace(&mut self.blockless_return_capture, saved_capture)
                .and_then(|(_, ty)| ty);
            if scope.return_types.is_empty() {
                implicit_return
            } else {
                let mut all_types = scope.return_types.clone();
                all_types.push(implicit_return);
                Self::merge_reachable_types(all_types)
            }
        } else if self.analyzing_rbi_declaration {
            Type::Untyped
        } else {
            Type::Nil
        };
        self.registry.end_method_body();
        let proc_param_calls =
            std::mem::replace(&mut self.proc_param_calls, saved_proc_param_calls)
                .unwrap_or_default();
        let late_block_forwards =
            std::mem::replace(&mut self.late_block_forwards, saved_late_block_forwards);
        self.macro_define_method_offsets = saved_macro_offsets;
        self.suppress_body_call_sites = saved_suppress_call_sites;
        if method_name != "initialize"
            && let Some(body) = def_node.body()
        {
            self.record_method_return_site(
                class_name,
                &method_name,
                is_singleton,
                &body,
                return_type.clone(),
                None,
            );
            // `ParamRef` counts only positional parameters.
            let required: Vec<(usize, &str)> = param_infos
                .iter()
                .filter(|param| {
                    matches!(
                        param.kind,
                        ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                    )
                })
                .enumerate()
                .filter(|(_, param)| param.kind == ParamKind::Required && !param.name.is_empty())
                .map(|(index, param)| (index, param.name.as_str()))
                .collect();
            let flows = param_flow::param_flows(&body, &required);
            let proc_calls = Self::merge_proc_param_calls(&flows, proc_param_calls);
            self.registry.set_param_flows(
                class_name,
                &method_name,
                is_singleton,
                flows,
                &return_type,
                proc_calls,
            );
        }

        let body_scan_summary = def_node.body().and_then(|body| {
            has_body_scan_summary
                .then(|| self.scan_method_body_summary(class_name, &body, parse_result, &scope))
        });
        self.active_loop_entry_scopes = saved_active_loop_entry_scopes;
        let (
            (shape_lost_params, shape_lost_keywords, shape_lost_on_references),
            unresolved_block_receivers,
            has_case_class_dispatch,
            has_super_call,
            has_source_predicate_call,
            suppressed_call_sites,
        ) = self
            .active_method_body
            .take()
            .map(|body| {
                (
                    (
                        body.shape_lost_params,
                        body.shape_lost_keywords,
                        body.shape_lost_on_references,
                    ),
                    body.unresolved_block_receivers,
                    body.has_case_class_dispatch,
                    body.has_super_call,
                    body.has_source_predicate_call,
                    body.suppressed_call_sites,
                )
            })
            .unwrap_or_default();
        self.active_method_body = saved_active_method_body;
        let shape_lost_on_references =
            Self::reference_calls_reaching_return(shape_lost_on_references, &return_type);
        if (!shape_lost_params.is_empty()
            || !shape_lost_keywords.is_empty()
            || !shape_lost_on_references.is_empty())
            && self.track_deferred_block_receiver_bodies
        {
            self.param_dependent_bodies.push(ParamDependentBody {
                owner: Sym::new(class_name),
                method: Sym::new(&method_name),
                is_singleton,
                def_offset: def_node.location().start_offset(),
                positional: shape_lost_params,
                keywords: shape_lost_keywords,
                reference_calls: shape_lost_on_references,
            });
        }
        if let Some(summary) = &body_scan_summary {
            let yield_param_types: Vec<Type> = summary
                .yield_param_types
                .iter()
                .map(|types| {
                    if types.is_empty() {
                        Type::Untyped
                    } else {
                        Type::from_type_vec(types.clone())
                    }
                })
                .collect();
            if !yield_param_types.is_empty() {
                let yield_type = Self::enumerator_yielder_emit_type_from_params(yield_param_types);
                return_type = Self::refine_enumerator_yield_in_type(return_type, &yield_type);
            }
        }

        let mut last_is_ivar_assign = false;
        if let Some(body) = def_node.body() {
            last_is_ivar_assign = Self::last_statement_is_ivar_assign(&body);
        }
        // A replayed body's placeholder `untyped` is not its result: a void here would stop
        // the replay from typing the body.
        if !is_singleton
            && !return_is_replay_placeholder
            && self.is_void_by_convention_ex(
                class_name,
                &method_name,
                &return_type,
                last_is_ivar_assign,
            )
        {
            return_type = Type::Void;
        }

        // A bare `new` builds an instance unless the class defines its own `self.new`.
        if is_singleton
            && Self::def_body_returns_only_bare_new(&def_node)
            && !self
                .registry
                .method_call_has_user_source_definition(class_name, "new", true)
        {
            return_type = Type::InstanceType;
        }

        let has_deferred_block_receiver_return = !unresolved_block_receivers.is_empty()
            && (Self::type_contains_receiver_resolution_ref(&return_type)
                || Self::type_contains_untyped(&return_type));

        let _ = positional_count;

        let proxy_param_infos = param_infos.clone();
        self.collect_plain_mixin_hook_mixins(
            class_name,
            &method_name,
            is_singleton,
            &def_node,
            parse_result,
            &proxy_param_infos,
        );
        let needs_late_constant_return = Self::type_needs_backward_propagation(&return_type)
            && def_node.body().is_some_and(|body| {
                Self::source_slice_may_contain_constant_reference(
                    parse_result.source(),
                    body.location().start_offset(),
                    body.location().end_offset(),
                )
            });
        self.record_rbs_param_annotations(
            class_name,
            &method_name,
            is_singleton,
            &rbs_param_annotations,
        );
        self.registry.add_method_def_with_file_path(
            class_name,
            MethodDef {
                name: Sym::new(&method_name),
                param_infos,
                raw_return_type: return_type,
                sorbet_modifier_comments,
                rbs_annotated: has_rbs_param_annotations,
                origin: def_origin(has_rbs_param_annotations, false),
                attr_ivar: None,
                is_singleton,
                rbs_method_types: Default::default(),
                extra_overloads: Vec::new(),
                loc: Some(method_loc),
            },
            if class_name == "Object" {
                self.file_path.as_deref()
            } else {
                None
            },
        );

        if method_name == "initialize" && !is_singleton {
            let passthroughs = def_node
                .body()
                .map(|body| {
                    self.collect_initialize_param_passthroughs(
                        class_name,
                        &body,
                        parse_result,
                        &scope,
                        &proxy_param_infos,
                    )
                })
                .unwrap_or_default();
            self.registry
                .set_initialize_param_passthroughs(class_name, passthroughs);
        }

        let has_positional_params = proxy_param_infos.iter().any(|pi| {
            matches!(
                pi.kind,
                ParamKind::Required
                    | ParamKind::Optional
                    | ParamKind::Rest
                    | ParamKind::KeywordRequired
                    | ParamKind::KeywordOptional
                    | ParamKind::DoubleRest
            )
        });
        let needs_late_ivar_return =
            proxy_param_infos.is_empty() && Self::def_body_is_single_ivar_read(&def_node);
        let needs_late_hash_splat = def_node.body().is_some_and(|body| {
            Self::source_slice_may_contain(
                parse_result.source(),
                body.location().start_offset(),
                body.location().end_offset(),
                b"**",
            )
        });
        if has_source_predicate_call {
            self.source_predicate_callers
                .insert(def_node.location().start_offset());
        }
        let has_existing_defer_reason = has_positional_params
            || needs_late_constant_return
            || needs_late_ivar_return
            || needs_late_hash_splat;
        let has_super_call = has_super_call || Self::def_has_bare_super_default(&def_node);
        let defers_body =
            (has_existing_defer_reason || has_deferred_block_receiver_return || has_super_call)
                && !rbs_inline_annotated
                && !sig_annotated;
        // A block passed on to a method not typed yet returns what that method makes of it.
        let replays_block_forward =
            !late_block_forwards.is_empty() && !rbs_inline_annotated && !sig_annotated;
        if defers_body && !suppressed_call_sites.is_empty() {
            self.suppressed_body_call_sites
                .insert(def_node.location().start_offset(), suppressed_call_sites);
        } else {
            for (owner, site) in suppressed_call_sites {
                self.registry.add_call_site(&owner, site);
            }
        }
        if defers_body || replays_block_forward {
            self.deferred_method_bodies.push(DeferredMethodBody {
                class_name: class_name.to_string(),
                is_singleton,
                start_offset: def_node.location().start_offset(),
                has_existing_defer_reason,
                late_block_forwards,
                has_case_class_dispatch,
                has_super_call,
                unresolved_block_receivers: has_deferred_block_receiver_return
                    .then_some(unresolved_block_receivers),
            });
        }

        if method_name == "===" {
            self.source_case_equality_defs.insert(
                (class_name.to_string(), is_singleton),
                String::from_utf8_lossy(def_node.location().as_slice()).into(),
            );
        }

        let existing_block_meta = self
            .registry
            .lookup_method_block_meta(class_name, &method_name, is_singleton)
            .cloned()
            .unwrap_or_default();
        let yield_param_types = if let Some(meta) = &rbs_block_meta {
            meta.yield_param_types.clone()
        } else {
            let inferred_types: Vec<Type> = body_scan_summary
                .as_ref()
                .map(|summary| {
                    summary
                        .yield_param_types
                        .iter()
                        .map(|types| {
                            if types.is_empty() {
                                Type::Untyped
                            } else {
                                Type::from_type_vec(types.clone())
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let param_count = inferred_types
                .len()
                .max(existing_block_meta.yield_param_types.len());
            (0..param_count)
                .map(|index| {
                    let inferred = inferred_types.get(index);
                    let existing = existing_block_meta.yield_param_types.get(index);
                    match (inferred, existing) {
                        (Some(Type::Bot), Some(existing)) => existing.clone(),
                        (Some(inferred), Some(Type::Bot)) => inferred.clone(),
                        (Some(inferred), Some(existing)) => {
                            inferred.clone().union_with(existing.clone())
                        }
                        (Some(inferred), None) => inferred.clone(),
                        (None, Some(existing)) => existing.clone(),
                        (None, None) => Type::Bot,
                    }
                })
                .collect()
        };
        let block_return_type = rbs_block_meta
            .as_ref()
            .and_then(|meta| meta.return_type.clone());
        let forwarded_block = if rbs_block_meta.is_some() {
            None
        } else {
            scope
                .forwarded_block
                .clone()
                .map(|(name, is_singleton)| (name.into(), is_singleton))
        };
        let yield_requires_block = if body_scan_summary
            .as_ref()
            .is_some_and(|summary| summary.yields)
        {
            def_node.body().and_then(|body| {
                self.method_body_yield_requires_block(
                    class_name,
                    &body,
                    scope.current_block_param_name.as_deref(),
                    body_scan_summary
                        .as_ref()
                        .is_some_and(|summary| summary.block_param_written),
                    is_singleton,
                )
            })
        } else {
            None
        };
        let yields_at_least_once = body_scan_summary
            .as_ref()
            .is_some_and(|summary| summary.yields)
            && def_node.body().is_some_and(|body| {
                Self::method_body_yields_at_least_once(
                    &body,
                    scope.current_block_param_name.as_deref(),
                )
            });
        self.registry.set_method_block_meta(
            class_name,
            &method_name,
            is_singleton,
            MethodBlockMeta {
                yield_param_types,
                return_type: block_return_type,
                forwarded_block,
                yields: rbs_block_meta.as_ref().is_some_and(|meta| meta.yields)
                    || body_scan_summary
                        .as_ref()
                        .is_some_and(|summary| summary.yields)
                    || existing_block_meta.yields,
                yields_at_least_once,
                yield_requires_block,
                block_flow: block_flow::summarize_block_flow(
                    &def_node,
                    scope.current_block_param_name.as_deref(),
                ),
                blockless_return: blockless_return
                    .filter(|_| self.block_given_guard_is_trusted(class_name, is_singleton)),
            },
        );
        self.record_method_definition_hover_snapshot(
            class_name,
            &method_name,
            parse_result.source(),
            def_node.location().start_offset(),
            is_singleton,
        );
        if !is_singleton {
            self.register_mailer_action_proxy(
                class_name,
                &method_name,
                &proxy_param_infos,
                method_loc,
            );
        }
        self.enter_method_body_context(saved_ctx);
    }

    pub(in crate::inference) fn refine_active_model_initializer_attributes(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let def_node = node.as_def_node().expect("must be DefNode");
        let Some(body) = def_node.body() else {
            return;
        };

        let mut scope = Scope {
            method_name: Some("initialize".to_string()),
            singleton_dispatch: false,
            method_context_singleton_dispatch: Some(false),
            ..Default::default()
        };
        scope.active_refinements =
            self.active_refinement_set_at(def_node.location().start_offset());
        let (_, param_infos) = self.collect_param_info(&def_node, class_name, parse_result);
        let method_loc =
            offset_to_location(parse_result.source(), def_node.location().start_offset());
        let param_definition_locations =
            Self::method_param_definition_locations(&def_node, parse_result.source(), method_loc);
        let mut pos_idx = 0;
        for pi in &param_infos {
            match pi.kind {
                ParamKind::Required | ParamKind::Optional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::ParamRef(pos_idx));
                    }
                    pos_idx += 1;
                }
                ParamKind::Rest => {
                    if !pi.name.is_empty() {
                        scope.set(
                            &pi.name,
                            Type::Array(Some(Box::new(Type::ParamRef(pos_idx)))),
                        );
                    }
                    pos_idx += 1;
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    if !pi.name.is_empty() {
                        scope.set(&pi.name, Type::KeywordParamRef(Sym::new(&pi.name)));
                    }
                }
                ParamKind::DoubleRest if !pi.name.is_empty() => {
                    scope.set(
                        &pi.name,
                        Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(Type::Untyped))),
                    );
                }
                _ => {}
            }
        }
        for (name, loc) in param_definition_locations {
            if scope.get(&name).is_some() {
                scope.set_definition(&name, loc);
            }
        }

        self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
        let method_loc =
            offset_to_location(parse_result.source(), def_node.location().start_offset());
        self.refine_active_model_attributes_from_initialize(
            class_name,
            &body,
            parse_result,
            &scope,
            method_loc,
        );
    }
}
