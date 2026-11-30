//! Recording hover and definition snapshots while walking source.

use super::*;

#[derive(Clone, Copy)]
struct MethodParamHoverContext<'a> {
    class_name: &'a str,
    method_name: &'a str,
    is_singleton: bool,
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn push_super_hover_snapshot(
        &mut self,
        class_name: &str,
        super_node: &Node<'_>,
        scope: &Scope,
        ty: &Type,
    ) {
        let loc = super_node.location();
        let end = loc.start_offset().saturating_add(5).min(loc.end_offset());
        self.push_hover_snapshot(HoverSnapshot {
            start: loc.start_offset(),
            end,
            name: "super".to_string(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
    }

    pub(in crate::inference) fn push_class_or_module_definition_hover(
        &mut self,
        name_node: &Node<'_>,
        qualified_name: &str,
    ) {
        if qualified_name.is_empty() || qualified_name == "Unknown" {
            return;
        }
        match name_node {
            Node::ConstantPathNode { .. } => {
                let path_node = name_node
                    .as_constant_path_node()
                    .expect("must be ConstantPathNode");
                if let Some(parent) = path_node.parent()
                    && let Some((parent_name, _)) = qualified_name.rsplit_once("::")
                {
                    self.push_class_or_module_definition_hover(&parent, parent_name);
                }
                let loc = path_node.name_loc();
                self.push_class_or_module_definition_hover_span(
                    loc.start_offset(),
                    loc.end_offset(),
                    qualified_name,
                );
            }
            _ => {
                let loc = name_node.location();
                self.push_class_or_module_definition_hover_span(
                    loc.start_offset(),
                    loc.end_offset(),
                    qualified_name,
                );
            }
        }
    }

    fn push_class_or_module_definition_hover_span(
        &mut self,
        start: usize,
        end: usize,
        qualified_name: &str,
    ) {
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: qualified_name.to_string(),
            target: HoverTarget::Value(Type::Singleton(Sym::new(qualified_name))),
            class_context: qualified_name.to_string(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
        self.push_definition_snapshot(DefinitionSnapshot {
            start,
            end,
            target: DefinitionLookupTarget::TypeDefinition(Type::Singleton(Sym::new(
                qualified_name,
            ))),
        });
    }

    /// Stops recording hover and coverage for a pre-scan whose view of the source is
    /// incomplete, such as one that does not apply branch narrowing.
    pub(in crate::inference) fn suspend_source_observations(&mut self) -> SuspendedObservations {
        SuspendedObservations {
            hover: std::mem::replace(&mut self.record_hover_snapshots, false),
            coverage: self.coverage_recorder.take(),
        }
    }

    pub(in crate::inference) fn resume_source_observations(
        &mut self,
        saved: SuspendedObservations,
    ) {
        self.record_hover_snapshots = saved.hover;
        self.coverage_recorder = saved.coverage;
    }

    pub(in crate::inference) fn push_hover_snapshot(&mut self, snapshot: HoverSnapshot) {
        if self.record_hover_snapshots {
            if let Some(recorder) = self.coverage_recorder.as_mut() {
                recorder.record_hover_snapshot(snapshot.clone());
            }
            self.var_snapshots.push(snapshot);
        } else if let Some(recorder) = self.coverage_recorder.as_mut() {
            recorder.record_hover_snapshot(snapshot);
        }
    }

    pub(in crate::inference) fn push_definition_snapshot(&mut self, snapshot: DefinitionSnapshot) {
        if self.record_hover_snapshots {
            self.definition_snapshots.push(snapshot);
        }
    }

    pub(in crate::inference) fn push_source_definition_snapshot(
        &mut self,
        start: usize,
        end: usize,
        loc: SourceLocation,
    ) {
        self.push_definition_snapshot(DefinitionSnapshot {
            start,
            end,
            target: DefinitionLookupTarget::Source(loc),
        });
    }

    pub(in crate::inference) fn push_method_definition_lookup_snapshot(
        &mut self,
        start: usize,
        end: usize,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) {
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: method_name.to_string(),
            target: HoverTarget::MethodDefinition {
                owner_type: Type::Class(Sym::new(class_name)),
                is_singleton,
            },
            class_context: class_name.to_string(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
        self.push_definition_snapshot(DefinitionSnapshot {
            start,
            end,
            target: DefinitionLookupTarget::MethodDefinition {
                owner_type: Type::Class(Sym::new(class_name)),
                method_name: method_name.to_string(),
                is_singleton,
            },
        });
    }

    pub(in crate::inference) fn literal_name_offsets(
        source: &[u8],
        node: &Node<'_>,
        name: &str,
    ) -> (usize, usize) {
        let start = node.location().start_offset().min(source.len());
        let end = node.location().end_offset().min(source.len());
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty() || start >= end || name_bytes.len() > end - start {
            return (start, end);
        }
        if let Some(idx) = source[start..end]
            .windows(name_bytes.len())
            .position(|window| window == name_bytes)
        {
            let name_start = start + idx;
            (name_start, name_start + name_bytes.len())
        } else {
            (start, end)
        }
    }

    pub(in crate::inference) fn literal_name_location(
        source: &[u8],
        node: &Node<'_>,
        name: &str,
    ) -> SourceLocation {
        let (start, _) = Self::literal_name_offsets(source, node, name);
        offset_to_location(source, start)
    }

    pub(in crate::inference) fn literal_definition_offsets(
        source: &[u8],
        node: &Node<'_>,
        name: &str,
    ) -> (usize, usize) {
        let (name_start, name_end) = Self::literal_name_offsets(source, node, name);
        let node_start = node.location().start_offset().min(source.len());
        if node_start + 1 == name_start && source.get(node_start).is_some_and(|byte| *byte == b':')
        {
            (node_start, name_end)
        } else {
            (name_start, name_end)
        }
    }

    pub(in crate::inference) fn push_method_name_argument_definition_snapshot(
        &mut self,
        source: &[u8],
        name_node: &Node<'_>,
        receiver_type: Type,
        method_name: &str,
    ) {
        let (start, end) = Self::literal_name_offsets(source, name_node, method_name);
        let (definition_start, definition_end) =
            Self::literal_definition_offsets(source, name_node, method_name);
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: method_name.to_string(),
            target: HoverTarget::MethodCall {
                receiver_type: receiver_type.clone(),
                result_type: Type::ReceiverMethodRef(
                    Box::new(receiver_type.clone()),
                    Sym::new(method_name),
                ),
                has_block: false,
                safe_navigation: false,
                singleton_dispatch: false,
                respond_to_guards: Vec::new(),
            },
            class_context: String::new(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
        self.push_definition_snapshot(DefinitionSnapshot {
            start: definition_start,
            end: definition_end,
            target: DefinitionLookupTarget::MethodCall {
                receiver_type,
                method_name: method_name.to_string(),
            },
        });
    }

    pub(in crate::inference) fn record_definition(&mut self, symbol: &str) {
        self.file_deps.defined_symbols.insert(symbol.to_string());
    }

    pub(in crate::inference) fn record_reference(&mut self, symbol: &str) {
        if !self.file_deps.defined_symbols.contains(symbol) {
            self.file_deps.referenced_symbols.insert(symbol.to_string());
        }
    }

    pub(in crate::inference) fn record_method_definition_hover_snapshot(
        &mut self,
        class_name: &str,
        method_name: &str,
        source: &[u8],
        def_start_offset: usize,
        is_singleton: bool,
    ) {
        if !self.record_hover_snapshots || !self.record_annotated_method_body_hover_snapshots {
            return;
        }
        let Some((start, end)) =
            Self::find_method_name_span_in_definition(source, def_start_offset, method_name)
        else {
            return;
        };
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end,
            name: method_name.to_string(),
            target: HoverTarget::MethodDefinition {
                owner_type: Type::Class(Sym::new(class_name)),
                is_singleton,
            },
            class_context: class_name.to_string(),
            method_context: None,
            method_context_singleton_dispatch: None,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn record_annotated_method_body_hover_snapshots(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        param_infos: &[ParamInfo],
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Type {
        if !self.record_hover_snapshots {
            return Type::Untyped;
        }

        let mut scope = Scope {
            method_name: Some(method_name.to_string()),
            singleton_dispatch: is_singleton,
            method_context_singleton_dispatch: Some(is_singleton),
            ..Default::default()
        };
        scope.active_refinements = Arc::new(self.active_refinements.clone());

        if let Some(sig) =
            self.registry
                .lookup_method_sig_with_hint(class_name, method_name, is_singleton)
        {
            for (param_info, param) in param_infos.iter().zip(sig.params.iter()) {
                if param_info.name.is_empty() {
                    continue;
                }
                scope.set(&param_info.name, param.param_type.clone());
                if param_info.kind == ParamKind::Block {
                    scope.current_block_param_name = Some(param_info.name.clone());
                }
            }
        }

        let registry_backup = self.registry.clone();
        let constants_backup = self.constants.clone();
        let constant_name_sequences_backup = self.constant_name_sequences.clone();
        let merged_stdlib_classes_backup = self.merged_stdlib_classes.clone();
        let merged_external_classes_backup = self.merged_external_classes.clone();
        let file_deps_backup = self.file_deps.clone();
        let deferred_method_bodies_backup = self.deferred_method_bodies.clone();
        let with_options_stack_backup = self.with_options_stack.clone();

        let implicit_return =
            self.infer_body_return_type(class_name, body, parse_result, &mut scope);
        let actual_return = if scope.return_types.is_empty() {
            implicit_return
        } else {
            let mut all_types = scope.return_types.clone();
            all_types.push(implicit_return);
            Self::merge_reachable_types(all_types)
        };

        self.registry = registry_backup;
        self.constants = constants_backup;
        self.constant_name_sequences = constant_name_sequences_backup;
        self.merged_stdlib_classes = merged_stdlib_classes_backup;
        self.merged_external_classes = merged_external_classes_backup;
        self.file_deps = file_deps_backup;
        self.deferred_method_bodies = deferred_method_bodies_backup;
        self.with_options_stack = with_options_stack_backup;
        actual_return
    }

    pub(in crate::inference) fn declared_method_return_types(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        fallback: &Type,
    ) -> Vec<Type> {
        let Some(sig) =
            self.registry
                .lookup_method_sig_exact(class_name, method_name, is_singleton)
        else {
            return vec![fallback.clone()];
        };
        let mut returns = Vec::with_capacity(sig.overloads.len() + 1);
        returns.push(sig.return_type);
        returns.extend(
            sig.overloads
                .into_iter()
                .map(|overload| overload.return_type),
        );
        if returns.is_empty() {
            returns.push(fallback.clone());
        }
        returns
    }

    pub(in crate::inference) fn record_method_return_site(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        body: &Node<'_>,
        actual: Type,
        declared: Option<Vec<Type>>,
    ) {
        if !self.record_hover_snapshots || method_name == "initialize" {
            return;
        }
        let start = body.location().start_offset();
        let end = body.location().end_offset();
        if start >= end {
            return;
        }
        self.method_return_sites.push(MethodReturnSite {
            start,
            end,
            class_name: class_name.to_string(),
            method_name: method_name.to_string(),
            is_singleton,
            actual,
            declared,
        });
    }

    fn find_method_name_span_in_definition(
        source: &[u8],
        def_start_offset: usize,
        method_name: &str,
    ) -> Option<(usize, usize)> {
        let line_end = source[def_start_offset..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|idx| def_start_offset + idx)
            .unwrap_or(source.len());
        let header = std::str::from_utf8(source.get(def_start_offset..line_end)?).ok()?;
        let rel = header.find(method_name)?;
        let start = def_start_offset + rel;
        Some((start, start + method_name.len()))
    }

    pub(in crate::inference) fn record_method_param_hover_snapshots(
        &mut self,
        class_name: &str,
        method_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        is_singleton: bool,
    ) {
        self.record_method_param_hover_snapshots_with_signature(
            class_name,
            method_name,
            def_node,
            parse_result,
            is_singleton,
            None,
        );
    }

    pub(in crate::inference) fn record_annotated_method_param_hover_snapshots(
        &mut self,
        class_name: &str,
        method_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        is_singleton: bool,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let signature =
            self.registry
                .lookup_method_sig_exact(class_name, method_name, is_singleton);
        self.record_method_param_hover_snapshots_with_signature(
            class_name,
            method_name,
            def_node,
            parse_result,
            is_singleton,
            signature.as_ref(),
        );
    }

    fn record_method_param_hover_snapshots_with_signature(
        &mut self,
        class_name: &str,
        method_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        is_singleton: bool,
        signature: Option<&MethodSig>,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let Some(params) = def_node.parameters() else {
            return;
        };

        let source = parse_result.source();
        let def_start = def_node.location().start_offset();
        let method_loc = offset_to_location(source, def_start);
        let mut positional_index = 0usize;
        let hover_context = MethodParamHoverContext {
            class_name,
            method_name,
            is_singleton,
        };

        for param in params.requireds().iter() {
            if let Some((name, ty, start, end)) =
                Self::extract_method_param_hover_target(&param, positional_index)
            {
                let ty = self.method_param_hover_type(class_name, signature, &name, false, ty);
                self.push_method_param_hover_snapshot(
                    &hover_context,
                    start..end,
                    &name,
                    ty,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
                positional_index += 1;
            }
        }
        for param in params.optionals().iter() {
            if let Some((name, ty, start, end)) =
                Self::extract_method_param_hover_target(&param, positional_index)
            {
                let ty = self.method_param_hover_type(class_name, signature, &name, false, ty);
                self.push_method_param_hover_snapshot(
                    &hover_context,
                    start..end,
                    &name,
                    ty,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
                positional_index += 1;
            }
        }
        if let Some(rest) = params.rest()
            && let Some((name, ty, start, end)) =
                Self::extract_method_param_hover_target(&rest, positional_index)
        {
            let ty = self.method_param_hover_type(class_name, signature, &name, true, ty);
            self.push_method_param_hover_snapshot(
                &hover_context,
                start..end,
                &name,
                ty,
                offset_to_location_from(source, def_start, method_loc, start),
            );
        }
        for param in params.keywords().iter() {
            if let Some((name, ty, start, end)) = Self::extract_method_keyword_hover_target(&param)
            {
                let ty = self.method_param_hover_type(class_name, signature, &name, false, ty);
                self.push_method_param_hover_snapshot(
                    &hover_context,
                    start..end,
                    &name,
                    ty,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
            }
        }
        if let Some(kw_rest) = params.keyword_rest()
            && let Some((name, ty, start, end)) =
                Self::extract_method_keyword_rest_hover_target(&kw_rest)
        {
            let ty = self.method_param_hover_type(class_name, signature, &name, false, ty);
            self.push_method_param_hover_snapshot(
                &hover_context,
                start..end,
                &name,
                ty,
                offset_to_location_from(source, def_start, method_loc, start),
            );
        }
        if let Some(block) = params
            .block()
            .and_then(|node| node.as_block_parameter_node())
            && let Some(name_raw) = block.name()
        {
            let name = String::from_utf8_lossy(name_raw.as_slice()).to_string();
            let start = block.location().start_offset() + 1;
            let ty =
                self.method_param_hover_type(class_name, signature, &name, false, Type::Untyped);
            self.push_method_param_hover_snapshot(
                &hover_context,
                start..(start + name.len()),
                &name,
                ty,
                offset_to_location_from(source, def_start, method_loc, start),
            );
        }
    }

    fn method_param_hover_type(
        &self,
        class_name: &str,
        signature: Option<&MethodSig>,
        name: &str,
        is_rest: bool,
        fallback: Type,
    ) -> Type {
        let Some(signature) = signature else {
            return fallback;
        };
        let Some((param_index, _)) = signature
            .params
            .iter()
            .enumerate()
            .find(|(_, param)| param.name == name)
        else {
            return fallback;
        };
        let Some(ty) = self.registry.get_annotated_param_type(
            class_name,
            &signature.name,
            signature.is_singleton,
            param_index,
        ) else {
            return fallback;
        };
        if is_rest {
            Type::Array(Some(Box::new(ty)))
        } else {
            ty
        }
    }

    pub(in crate::inference) fn method_param_definition_locations(
        def_node: &ruby_prism::DefNode<'_>,
        source: &[u8],
        method_loc: SourceLocation,
    ) -> HashMap<String, SourceLocation> {
        let mut locations = HashMap::new();
        let Some(params) = def_node.parameters() else {
            return locations;
        };

        let def_start = def_node.location().start_offset();
        let mut positional_index = 0usize;
        for param in params.requireds().iter() {
            if let Some((name, _, start, _)) =
                Self::extract_method_param_hover_target(&param, positional_index)
            {
                locations.insert(
                    name,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
                positional_index += 1;
            }
        }
        for param in params.optionals().iter() {
            if let Some((name, _, start, _)) =
                Self::extract_method_param_hover_target(&param, positional_index)
            {
                locations.insert(
                    name,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
                positional_index += 1;
            }
        }
        if let Some(rest) = params.rest()
            && let Some((name, _, start, _)) =
                Self::extract_method_param_hover_target(&rest, positional_index)
        {
            locations.insert(
                name,
                offset_to_location_from(source, def_start, method_loc, start),
            );
        }
        for param in params.keywords().iter() {
            if let Some((name, _, start, _)) = Self::extract_method_keyword_hover_target(&param) {
                locations.insert(
                    name,
                    offset_to_location_from(source, def_start, method_loc, start),
                );
            }
        }
        if let Some(kw_rest) = params.keyword_rest()
            && let Some((name, _, start, _)) =
                Self::extract_method_keyword_rest_hover_target(&kw_rest)
        {
            locations.insert(
                name,
                offset_to_location_from(source, def_start, method_loc, start),
            );
        }
        if let Some(block) = params
            .block()
            .and_then(|node| node.as_block_parameter_node())
            && let Some(name_raw) = block.name()
        {
            let name = String::from_utf8_lossy(name_raw.as_slice()).to_string();
            locations.insert(
                name,
                offset_to_location_from(
                    source,
                    def_start,
                    method_loc,
                    block.location().start_offset() + 1,
                ),
            );
        }

        locations
    }

    pub(in crate::inference) fn record_method_default_value_hover_snapshots(
        &mut self,
        class_name: &str,
        method_name: &str,
        def_node: &ruby_prism::DefNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let Some(params) = def_node.parameters() else {
            return;
        };

        for param in params.optionals().iter() {
            if let Node::OptionalParameterNode { .. } = &param {
                let opt = param
                    .as_optional_parameter_node()
                    .expect("must be OptionalParameterNode");
                self.push_default_value_hover_snapshot(
                    class_name,
                    method_name,
                    &opt.value(),
                    parse_result,
                    scope,
                );
            }
        }
        for param in params.keywords().iter() {
            if let Node::OptionalKeywordParameterNode { .. } = &param {
                let kw = param
                    .as_optional_keyword_parameter_node()
                    .expect("must be OptionalKeywordParameterNode");
                self.push_default_value_hover_snapshot(
                    class_name,
                    method_name,
                    &kw.value(),
                    parse_result,
                    scope,
                );
            }
        }
    }

    fn push_default_value_hover_snapshot(
        &mut self,
        class_name: &str,
        method_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        let ty = self.infer_param_default_type(class_name, node, parse_result, scope);
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: String::new(),
            target: HoverTarget::Value(ty),
            class_context: class_name.to_string(),
            method_context: Some(method_name.to_string()),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
    }

    fn extract_method_param_hover_target(
        node: &Node<'_>,
        positional_index: usize,
    ) -> Option<(String, Type, usize, usize)> {
        match node {
            Node::RequiredParameterNode { .. } => {
                let req = node
                    .as_required_parameter_node()
                    .expect("must be RequiredParameterNode");
                let name = String::from_utf8_lossy(req.name().as_slice()).to_string();
                let start = node.location().start_offset();
                let end = start + name.len();
                Some((name, Type::ParamRef(positional_index), start, end))
            }
            Node::OptionalParameterNode { .. } => {
                let opt = node
                    .as_optional_parameter_node()
                    .expect("must be OptionalParameterNode");
                let name = String::from_utf8_lossy(opt.name().as_slice()).to_string();
                let start = node.location().start_offset();
                let end = start + name.len();
                Some((name, Type::ParamRef(positional_index), start, end))
            }
            Node::RestParameterNode { .. } => {
                let rest = node
                    .as_rest_parameter_node()
                    .expect("must be RestParameterNode");
                let name_raw = rest.name()?;
                let name = String::from_utf8_lossy(name_raw.as_slice()).to_string();
                let start = node.location().start_offset() + 1;
                let end = start + name.len();
                Some((
                    name,
                    Type::Array(Some(Box::new(Type::ParamRef(positional_index)))),
                    start,
                    end,
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_method_keyword_hover_target(
        node: &Node<'_>,
    ) -> Option<(String, Type, usize, usize)> {
        match node {
            Node::RequiredKeywordParameterNode { .. } => {
                let kw = node
                    .as_required_keyword_parameter_node()
                    .expect("must be RequiredKeywordParameterNode");
                let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                let start = node.location().start_offset();
                let end = start + name.len();
                Some((
                    name.clone(),
                    Type::KeywordParamRef(Sym::new(name)),
                    start,
                    end,
                ))
            }
            Node::OptionalKeywordParameterNode { .. } => {
                let kw = node
                    .as_optional_keyword_parameter_node()
                    .expect("must be OptionalKeywordParameterNode");
                let name = String::from_utf8_lossy(kw.name().as_slice()).to_string();
                let start = node.location().start_offset();
                let end = start + name.len();
                Some((
                    name.clone(),
                    Type::KeywordParamRef(Sym::new(name)),
                    start,
                    end,
                ))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn extract_method_keyword_rest_hover_target(
        node: &Node<'_>,
    ) -> Option<(String, Type, usize, usize)> {
        match node {
            Node::KeywordRestParameterNode { .. } => {
                let kw_rest = node
                    .as_keyword_rest_parameter_node()
                    .expect("must be KeywordRestParameterNode");
                let name_raw = kw_rest.name()?;
                let name = String::from_utf8_lossy(name_raw.as_slice()).to_string();
                let start = node.location().start_offset() + 2;
                let end = start + name.len();
                Some((name, Type::Untyped, start, end))
            }
            _ => None,
        }
    }

    fn push_method_param_hover_snapshot(
        &mut self,
        context: &MethodParamHoverContext<'_>,
        span: std::ops::Range<usize>,
        name: &str,
        ty: Type,
        definition_loc: SourceLocation,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        self.push_hover_snapshot(HoverSnapshot {
            start: span.start,
            end: span.end,
            name: name.to_string(),
            target: HoverTarget::Value(ty),
            class_context: context.class_name.to_string(),
            method_context: Some(context.method_name.to_string()),
            method_context_singleton_dispatch: Some(context.is_singleton),
        });
        self.push_source_definition_snapshot(span.start, span.end, definition_loc);
    }

    pub(in crate::inference) fn push_variable_write_hover(
        &mut self,
        class_name: &str,
        scope: &Scope,
        node: &Node<'_>,
        name: &str,
        ty: &Type,
    ) {
        if !self.record_hover_snapshots && self.coverage_recorder.is_none() {
            return;
        }
        let start = node.location().start_offset();
        self.push_hover_snapshot(HoverSnapshot {
            start,
            end: start + name.len(),
            name: name.to_string(),
            target: HoverTarget::Value(ty.clone()),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
    }

    pub(in crate::inference) fn push_value_hover_snapshot<F>(
        &mut self,
        class_name: &str,
        scope: &Scope,
        node: &Node<'_>,
        name: F,
        ty: Type,
    ) where
        F: FnOnce() -> String,
    {
        if !self.record_hover_snapshots {
            return;
        }
        self.push_hover_snapshot(HoverSnapshot {
            start: node.location().start_offset(),
            end: node.location().end_offset(),
            name: name(),
            target: HoverTarget::Value(ty),
            class_context: class_name.to_string(),
            method_context: scope.method_name.clone(),
            method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
        });
    }
}
