//! `super` calls.

use crate::inference::*;

struct SuperCallBlockInput<'scope, 'src> {
    targets: &'scope [(String, bool)],
    method_name: &'scope str,
    block_node: Option<ruby_prism::BlockNode<'src>>,
    class_name: &'scope str,
    parse_result: &'scope ParseResult<'src>,
    scope: &'scope Scope,
    positional_arg_types: &'scope [Type],
    keyword_arg_types: &'scope HashMap<String, Type>,
}

impl<'a> InferenceEngine<'a> {
    fn infer_super_call_block(
        &mut self,
        input: SuperCallBlockInput<'_, '_>,
    ) -> Option<HoverBlockSig> {
        let SuperCallBlockInput {
            targets,
            method_name,
            block_node,
            class_name,
            parse_result,
            scope,
            positional_arg_types,
            keyword_arg_types,
        } = input;
        let block = block_node?;
        let param_types = self.super_block_param_types(
            targets,
            method_name,
            positional_arg_types,
            keyword_arg_types,
        )?;
        let mut block_scope = scope.fork_for_block();
        if let Some(params) = block.parameters() {
            self.bind_call_block_param_types(
                class_name,
                &params,
                &param_types,
                parse_result,
                &mut block_scope,
            );
        }
        let return_type = if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        Some(Self::super_block_signature(param_types, return_type))
    }

    fn super_block_signature(param_types: Vec<Type>, return_type: Type) -> HoverBlockSig {
        HoverBlockSig {
            params: param_types
                .into_iter()
                .enumerate()
                .map(|(idx, ty)| Param {
                    name: format!("arg{idx}"),
                    param_type: ty,
                    kind: ParamKind::Required,
                })
                .collect(),
            return_type,
            required: true,
        }
    }

    /// Keywords that a `**rest` parameter of the `super` target collects.
    pub(in crate::inference) fn super_keyword_rest_shape(
        &self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
        keywords: &KeywordArgTypes,
    ) -> Option<Box<Type>> {
        let method = self
            .registry
            .lookup_method_def(owner, method_name, is_singleton)?;
        if !method
            .param_infos
            .iter()
            .any(|param| param.kind == ParamKind::DoubleRest)
        {
            return None;
        }
        let mut fields: Vec<RecordField> = keywords
            .iter()
            .filter(|(name, _)| {
                !method.param_infos.iter().any(|param| {
                    matches!(
                        param.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    ) && param.name == name.as_ref()
                })
            })
            .map(|(name, ty)| RecordField {
                key: RecordKey::Symbol(name.to_string()),
                value: ty.clone(),
                optional: false,
            })
            .collect();
        if fields.is_empty() {
            return None;
        }
        fields.sort_by_key(|field| field.to_string());
        Some(Box::new(Type::Record(fields)))
    }

    /// Return of the blocks that callers pass to the current method, once its call sites are known.
    fn current_call_site_block_return(&self, class_name: &str, scope: &Scope) -> Type {
        let Some(method_name) = scope.method_name.as_deref() else {
            return Type::BlockReturnRef;
        };
        let includer_sites = self
            .registry
            .module_call_sites_from_includers(class_name, method_name);
        let returns: Vec<Type> = self
            .registry
            .get_call_sites(class_name)
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == method_name
                    && site.method_is_singleton == scope.singleton_dispatch
            })
            .chain(&includer_sites)
            .filter_map(|site| site.block.as_ref())
            .map(|block| block.return_type.clone())
            // A block value that waits for a definition is not known in this walk.
            .filter(|return_type| {
                *return_type != Type::BlockReturnRef
                    && !return_type.is_unknown_call_result()
                    && !return_type.contains_block_yield_ref()
            })
            .collect();
        if returns.is_empty() {
            Type::BlockReturnRef
        } else {
            Type::from_type_vec_preserve_untyped(returns)
        }
    }

    /// Block parameter types accepted by every `super` target, joined per position.
    fn super_block_param_types(
        &mut self,
        targets: &[(String, bool)],
        method_name: &str,
        positional_arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
    ) -> Option<Vec<Type>> {
        let mut joined: Option<Vec<Vec<Type>>> = None;
        for (owner, is_singleton) in targets {
            let Some(param_types) =
                self.resolve_user_defined_block_param_types(owner, method_name, *is_singleton, 0)
            else {
                continue;
            };
            let bound_args = self
                .registry
                .lookup_method_def(owner, method_name, *is_singleton)
                .map(|method| {
                    let params: Vec<&ParamInfo> = method
                        .param_infos
                        .iter()
                        .filter(|param| {
                            matches!(
                                param.kind,
                                ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                            )
                        })
                        .collect();
                    crate::registry::argument_binding::bind_positional_arguments(
                        &params,
                        positional_arg_types,
                    )
                    .into_iter()
                    .zip(&params)
                    .map(|(bound, param)| {
                        if bound.is_empty() {
                            param.default_type.clone().unwrap_or(Type::Untyped)
                        } else {
                            Type::from_type_vec_preserve_untyped(bound)
                        }
                    })
                    .collect::<Vec<Type>>()
                })
                .unwrap_or_else(|| positional_arg_types.to_vec());
            let param_types: Vec<Type> = Self::substitute_user_defined_block_param_types(
                param_types,
                &bound_args,
                keyword_arg_types,
            )
            .iter()
            .map(|ty| self.resolve_receiver_method_refs(ty))
            .collect();
            let joined = joined.get_or_insert_with(Vec::new);
            if joined.len() < param_types.len() {
                joined.resize_with(param_types.len(), Vec::new);
            }
            for (slot, ty) in joined.iter_mut().zip(param_types) {
                Type::append_union_parts(slot, ty);
            }
        }
        joined.map(|joined| {
            joined
                .into_iter()
                .map(Type::from_type_vec_preserve_untyped)
                .collect()
        })
    }

    pub(in crate::inference) fn register_super_call_site(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<HoverBlockSig> {
        let super_node = node.as_super_node()?;
        let forwards_current_block = super_node
            .block()
            .as_ref()
            .and_then(|block| block.as_block_argument_node())
            .and_then(|block| block.expression())
            .and_then(|expression| expression.as_local_variable_read_node())
            .is_some_and(|read| {
                let name = String::from_utf8_lossy(read.name().as_slice());
                scope.current_block_param_name.as_deref() == Some(name.as_ref())
            });
        self.record_super_call_sites(
            class_name,
            scope,
            Some(node),
            super_node.block().and_then(|block| block.as_block_node()),
            forwards_current_block,
            parse_result,
        )
    }

    pub(in crate::inference) fn register_forwarding_super_call_site(
        &mut self,
        class_name: &str,
        scope: &Scope,
        block_node: Option<ruby_prism::BlockNode<'_>>,
        parse_result: &ParseResult<'_>,
    ) -> Option<HoverBlockSig> {
        let forwards_current_block =
            block_node.is_none() && scope.current_block_param_name.is_some();
        self.record_super_call_sites(
            class_name,
            scope,
            None,
            block_node,
            forwards_current_block,
            parse_result,
        )
    }

    fn record_super_call_sites(
        &mut self,
        class_name: &str,
        scope: &Scope,
        super_node: Option<&Node<'_>>,
        block_node: Option<ruby_prism::BlockNode<'_>>,
        forwards_current_block: bool,
        parse_result: &ParseResult<'_>,
    ) -> Option<HoverBlockSig> {
        let method_name = scope.method_name.clone()?;
        let targets =
            self.super_call_targets(class_name, &method_name, scope.singleton_dispatch)?;
        let SuperCallArguments::Bound {
            positional: arg_types,
            keywords: kw_types,
        } = self.super_call_arguments(class_name, scope, super_node, Some(parse_result))
        else {
            return None;
        };
        let block = if block_node.is_some() {
            self.infer_super_call_block(SuperCallBlockInput {
                targets: &targets,
                method_name: &method_name,
                block_node,
                class_name,
                parse_result,
                scope,
                positional_arg_types: &arg_types,
                keyword_arg_types: &kw_types,
            })
        } else if forwards_current_block {
            let return_type = self.current_call_site_block_return(class_name, scope);
            self.super_block_param_types(&targets, &method_name, &arg_types, &kw_types)
                .map(|param_types| Self::super_block_signature(param_types, return_type))
        } else {
            None
        };
        if forwards_current_block && let Some(block) = &block {
            let mut meta = self
                .registry
                .lookup_method_block_meta(class_name, &method_name, scope.singleton_dispatch)
                .cloned()
                .unwrap_or_default();
            meta.yield_param_types
                .resize_with(block.params.len(), || Type::Bot);
            for (ty, param) in meta.yield_param_types.iter_mut().zip(&block.params) {
                *ty = if *ty == Type::Bot {
                    param.param_type.clone()
                } else {
                    ty.clone().union_with(param.param_type.clone())
                };
            }
            meta.yields = true;
            self.registry.set_method_block_meta(
                class_name,
                &method_name,
                scope.singleton_dispatch,
                meta,
            );
        }
        let caller_context =
            Self::call_site_caller_context(class_name, scope, &arg_types, &kw_types, None, &None);
        let keyword_arg_types: KeywordArgTypes = kw_types
            .into_iter()
            .map(|(name, ty)| (name.into(), ty))
            .collect();
        for (owner, is_singleton) in &targets {
            let parent_returns_block_value = forwards_current_block
                && block
                    .as_ref()
                    .is_some_and(|block| block.return_type == Type::BlockReturnRef)
                && self
                    .registry
                    .lookup_method_def(owner, &method_name, *is_singleton)
                    .is_some_and(|method| method.raw_return_type == Type::BlockReturnRef);
            let call_site_block = block
                .as_ref()
                .filter(|block| {
                    parent_returns_block_value
                        || !forwards_current_block
                        || block.return_type != Type::BlockReturnRef
                })
                .map(|block| {
                    let mut block = block.clone();
                    if parent_returns_block_value {
                        block.return_type =
                            Type::MethodReturnRef(class_name.into(), method_name.clone().into());
                    }
                    Box::new(block)
                });
            let keyword_rest_shape = self.super_keyword_rest_shape(
                owner,
                &method_name,
                *is_singleton,
                &keyword_arg_types,
            );
            self.record_inferred_call_site(
                owner,
                CallSite {
                    method_name: method_name.clone().into(),
                    method_is_singleton: *is_singleton,
                    arg_types: arg_types.clone(),
                    keyword_arg_types: keyword_arg_types.clone(),
                    keyword_rest_shape,
                    block: call_site_block,
                    caller_context: caller_context.clone(),
                    open_splat: None,
                    self_call: false,
                },
            );
        }
        block
    }

    pub(in crate::inference) fn resolve_super_call_return(
        &mut self,
        class_name: &str,
        scope: &Scope,
        super_node: Option<&Node<'_>>,
        parse_result: Option<&ParseResult<'_>>,
        block: Option<&HoverBlockSig>,
        call_has_block: bool,
    ) -> Option<Type> {
        let method_name = scope.method_name.clone()?;
        if method_name == "initialize" {
            if scope.singleton_dispatch {
                return None;
            }
            return Some(Type::Void);
        }
        if scope.singleton_dispatch && method_name == "new" {
            return Some(Type::Class(Sym::new(class_name)));
        }
        // A DSL that retypes a column (`serialize`) is recorded here and comes before the column.
        if let Some(generated) = self.registry.generated_module_method_return(
            class_name,
            &method_name,
            scope.singleton_dispatch,
        ) {
            return Some(generated);
        }
        if !scope.singleton_dispatch
            && self.rails_feature_enabled()
            && let Some(column_type) = self
                .registry
                .generated_column_method_type(class_name, &method_name)
        {
            return Some(column_type);
        }
        let targets =
            self.super_call_targets(class_name, &method_name, scope.singleton_dispatch)?;
        let arguments = self.super_call_arguments(class_name, scope, super_node, parse_result);
        let self_type = scope.current_self_type(class_name);
        let returns: Vec<Type> = targets
            .iter()
            .filter_map(|(owner, is_singleton)| {
                self.super_target_return(
                    owner,
                    &method_name,
                    *is_singleton,
                    &arguments,
                    call_has_block,
                    &self_type,
                )
            })
            .collect();
        if returns.is_empty() {
            return None;
        }
        let return_type = Type::from_type_vec_preserve_untyped(returns);
        Some(if let Some(block) = block {
            Self::substitute_block_return_ref(return_type, &block.return_type)
        } else {
            return_type
        })
    }

    pub(in crate::inference) fn super_call_targets(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> Option<Vec<(String, bool)>> {
        self.ensure_class_available(class_name);
        let superclass = self.registry.get_superclass(class_name).map(str::to_string);
        if let Some(superclass) = &superclass {
            self.ensure_class_available(superclass);
        }
        let targets = self
            .registry
            .super_method_targets(class_name, method_name, is_singleton);
        if !targets.is_empty() {
            return Some(targets);
        }
        superclass.map(|superclass| vec![(superclass, is_singleton)])
    }

    fn super_target_return(
        &mut self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
        arguments: &SuperCallArguments,
        call_has_block: bool,
        self_type: &Type,
    ) -> Option<Type> {
        let raw_return = call_has_block
            .then(|| self.rbs_block_call_return(owner, method_name, is_singleton, self_type))
            .flatten();
        self.super_target_return_with_raw(owner, method_name, is_singleton, arguments, raw_return)
    }

    /// A call with a block reads the first RBS overload that takes one, since the block-less
    /// overloads (such as an `Enumerator` return) do not apply.
    fn rbs_block_call_return(
        &self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
        self_type: &Type,
    ) -> Option<Type> {
        let method = self
            .registry
            .lookup_method_def(owner, method_name, is_singleton)?;
        if !method.origin.is_rbs_file_source() {
            return None;
        }
        let method_type = method
            .rbs_method_types
            .iter()
            .find(|mt| mt.block.is_some())?;
        if !method_type.type_params.is_empty() {
            return None;
        }
        let ty = convert_imported_rbs_type(
            &method_type.function_type.return_type,
            self.registry.type_aliases(),
            Some(owner),
        );
        let ty = TypeRegistry::substitute_self_type_pub(&ty, self_type);
        Self::is_concrete(&ty).then_some(ty)
    }

    pub(in crate::inference) fn super_target_return_with_raw(
        &mut self,
        owner: &str,
        method_name: &str,
        is_singleton: bool,
        arguments: &SuperCallArguments,
        raw_return: Option<Type>,
    ) -> Option<Type> {
        let method_def = self
            .registry
            .lookup_method_def(owner, method_name, is_singleton)
            .or_else(|| {
                self.registry
                    .resolve_method_call_owners(owner, method_name, is_singleton)
                    .into_iter()
                    .find_map(|(owner, is_singleton)| {
                        self.registry
                            .lookup_method_def(&owner, method_name, is_singleton)
                    })
            })
            .cloned();
        let Some(method_def) = method_def else {
            return self.registry.lookup_method_return_type_with_hint(
                owner,
                method_name,
                is_singleton,
            );
        };
        let raw_return = raw_return.unwrap_or_else(|| method_def.raw_return_type.clone());
        if raw_return == Type::Untyped && !is_singleton && !method_def.origin.is_rbs_file_source() {
            return Some(Type::MethodReturnRef(
                Sym::new(owner),
                Sym::new(method_name),
            ));
        }
        let SuperCallArguments::Bound {
            positional,
            keywords,
        } = arguments
        else {
            return Some(raw_return);
        };
        let bound = argument_binding::bind_arguments(
            &method_def.param_infos,
            positional,
            keywords,
            ArgumentRules::Method,
        );
        Some(Self::substitute_param_refs_with_keywords(
            &raw_return,
            &bound.positional,
            &bound.keywords,
        ))
    }

    /// Arguments that `super` passes, with rest parameters expanded back to call-site positions.
    fn super_call_arguments(
        &mut self,
        class_name: &str,
        scope: &Scope,
        super_node: Option<&Node<'_>>,
        parse_result: Option<&ParseResult<'_>>,
    ) -> SuperCallArguments {
        let args = match (super_node.and_then(Node::as_super_node), parse_result) {
            (Some(super_node), Some(parse_result)) => {
                let explicit_empty = super_node.arguments().is_none()
                    && Self::source_slice_contains_explicit_empty_super(
                        parse_result.source(),
                        super_node.location().start_offset(),
                        super_node.location().end_offset(),
                    );
                if explicit_empty {
                    return SuperCallArguments::Bound {
                        positional: Vec::new(),
                        keywords: HashMap::new(),
                    };
                }
                super_node.arguments()
            }
            _ => None,
        };
        let Some(args) = args.filter(|args| {
            !(args.arguments().len() == 1
                && args
                    .arguments()
                    .iter()
                    .next()
                    .is_some_and(|arg| matches!(arg, Node::ForwardingArgumentsNode { .. })))
        }) else {
            return self
                .forwarded_super_arguments(class_name, scope)
                .unwrap_or(SuperCallArguments::SameAsCaller);
        };
        let Some(parse_result) = parse_result else {
            return SuperCallArguments::SameAsCaller;
        };
        let mut positional = Vec::new();
        let mut keywords = HashMap::new();
        for arg in args.arguments().iter() {
            if let Some(hash) = arg.as_keyword_hash_node() {
                keywords.extend(self.collect_keyword_arg_types_from_hash(
                    class_name,
                    &hash,
                    parse_result,
                    scope,
                ));
                for element in hash.elements().iter() {
                    let Some(read) = element
                        .as_assoc_splat_node()
                        .and_then(|splat| splat.value())
                        .and_then(|value| value.as_local_variable_read_node())
                    else {
                        continue;
                    };
                    let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                    keywords.extend(
                        self.current_keyword_rest_call_site_types(class_name, scope, &name),
                    );
                }
            } else if let Some(read) = arg
                .as_splat_node()
                .and_then(|splat| splat.expression())
                .and_then(|expression| expression.as_local_variable_read_node())
            {
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let Some(expanded) = self.current_rest_call_site_types(class_name, scope, &name)
                else {
                    return SuperCallArguments::SameAsCaller;
                };
                positional.extend(expanded);
            } else {
                positional.push(self.infer_node_type(class_name, &arg, parse_result, scope));
            }
        }
        SuperCallArguments::Bound {
            positional,
            keywords,
        }
    }

    /// Implicit `super` passes the current parameter values, so it re-expands `*rest`.
    fn forwarded_super_arguments(
        &mut self,
        class_name: &str,
        scope: &Scope,
    ) -> Option<SuperCallArguments> {
        let method_name = scope.method_name.clone()?;
        let sig = self.registry.lookup_method_sig(class_name, &method_name)?;
        let mut positional = Vec::with_capacity(sig.params.len());
        let mut keywords = HashMap::new();
        for param in &sig.params {
            match param.kind {
                ParamKind::Required | ParamKind::Optional => positional.push(
                    scope
                        .get(&param.name)
                        .cloned()
                        .unwrap_or_else(|| param.param_type.clone()),
                ),
                ParamKind::Rest => {
                    positional.extend(self.current_rest_call_site_types(
                        class_name,
                        scope,
                        &param.name,
                    )?);
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    keywords.insert(
                        param.name.clone(),
                        scope
                            .get(&param.name)
                            .cloned()
                            .unwrap_or_else(|| param.param_type.clone()),
                    );
                }
                ParamKind::DoubleRest | ParamKind::Block => {}
            }
        }
        Some(SuperCallArguments::Bound {
            positional,
            keywords,
        })
    }

    /// Call-site keywords collected by the current method's `**rest` parameter.
    pub(in crate::inference) fn current_keyword_rest_call_site_types(
        &self,
        class_name: &str,
        scope: &Scope,
        rest_name: &str,
    ) -> HashMap<String, Type> {
        let mut joined: HashMap<String, Type> = HashMap::new();
        let Some(method_name) = scope.method_name.as_deref() else {
            return joined;
        };
        let Some(method) =
            self.registry
                .lookup_method_def(class_name, method_name, scope.singleton_dispatch)
        else {
            return joined;
        };
        if !method
            .param_infos
            .iter()
            .any(|param| param.kind == ParamKind::DoubleRest && param.name == rest_name)
        {
            return joined;
        }
        let includer_sites = self
            .registry
            .module_call_sites_from_includers(class_name, method_name);
        for site in self
            .registry
            .get_call_sites(class_name)
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == method_name
                    && site.method_is_singleton == scope.singleton_dispatch
            })
            .chain(&includer_sites)
        {
            for (name, ty) in site.keyword_arg_types.iter() {
                if method.param_infos.iter().any(|param| {
                    matches!(
                        param.kind,
                        ParamKind::KeywordRequired | ParamKind::KeywordOptional
                    ) && param.name == name.as_ref()
                }) {
                    continue;
                }
                joined
                    .entry(name.to_string())
                    .and_modify(|current| *current = current.clone().union_with(ty.clone()))
                    .or_insert_with(|| ty.clone());
            }
        }
        joined
    }

    /// Per-position call-site types of the current method's rest parameter.
    pub(in crate::inference) fn current_rest_call_site_types(
        &self,
        class_name: &str,
        scope: &Scope,
        rest_name: &str,
    ) -> Option<Vec<Type>> {
        let method_name = scope.method_name.as_deref()?;
        let method =
            self.registry
                .lookup_method_def(class_name, method_name, scope.singleton_dispatch)?;
        let positional: Vec<&ParamInfo> = method
            .param_infos
            .iter()
            .filter(|param| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .collect();
        let rest_index = positional
            .iter()
            .position(|param| param.kind == ParamKind::Rest && param.name == rest_name)?;
        let trailing = positional.len() - rest_index - 1;
        let includer_sites = self
            .registry
            .module_call_sites_from_includers(class_name, method_name);
        let mut joined: Vec<Vec<Type>> = Vec::new();
        for site in self
            .registry
            .get_call_sites(class_name)
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == method_name
                    && site.method_is_singleton == scope.singleton_dispatch
            })
            .chain(&includer_sites)
        {
            let end = site.arg_types.len().saturating_sub(trailing);
            for (offset, ty) in site.arg_types.iter().take(end).skip(rest_index).enumerate() {
                if joined.len() <= offset {
                    joined.resize_with(offset + 1, Vec::new);
                }
                Type::append_union_parts(&mut joined[offset], ty.clone());
            }
        }
        Some(joined.into_iter().map(Type::merge_param_arg_vec).collect())
    }
}
