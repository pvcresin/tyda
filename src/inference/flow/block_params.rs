//! Binding block parameters and inferring block returns.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    fn extract_block_local_names_from_source(
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> HashSet<String> {
        let mut names = HashSet::new();
        let header_end = block
            .body()
            .map(|body| body.location().start_offset())
            .unwrap_or_else(|| block.location().end_offset());
        let header_bytes = match parse_result
            .source()
            .get(block.location().start_offset()..header_end)
        {
            Some(bytes) => bytes,
            None => return names,
        };
        let header = String::from_utf8_lossy(header_bytes);
        let Some(open_rel) = header.find('|') else {
            return names;
        };
        let after_open = &header[open_rel + 1..];
        let Some(close_inner_rel) = after_open.find('|') else {
            return names;
        };
        let inner = &after_open[..close_inner_rel];
        let Some(locals_part) = inner.split(';').nth(1) else {
            return names;
        };
        for raw_part in locals_part.split(',') {
            let trimmed = raw_part.trim();
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            {
                continue;
            }
            names.insert(trimmed.to_string());
        }
        names
    }

    pub(in crate::inference) fn block_scoped_local_names(
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> HashSet<String> {
        let mut names = Self::extract_block_local_names_from_source(block, parse_result);
        if let Some(params_node) = block.parameters() {
            Self::collect_block_param_names(&params_node, &mut names);
        }
        names
    }

    pub(in crate::inference) fn collect_block_param_names(
        node: &Node<'_>,
        names: &mut HashSet<String>,
    ) {
        match node {
            Node::BlockParametersNode { .. } => {
                if let Some(bp) = node.as_block_parameters_node()
                    && let Some(inner) = bp.parameters()
                {
                    for local in bp.locals().iter() {
                        if let Some(local) = local.as_block_local_variable_node() {
                            let name = local.name();
                            names.insert(String::from_utf8_lossy(name.as_slice()).to_string());
                        }
                    }
                    for required in inner.requireds().iter() {
                        Self::collect_block_param_names(&required, names);
                    }
                    for optional in inner.optionals().iter() {
                        Self::collect_block_param_names(&optional, names);
                    }
                    if let Some(rest) = inner.rest() {
                        Self::collect_block_param_names(&rest, names);
                    }
                    for post in inner.posts().iter() {
                        Self::collect_block_param_names(&post, names);
                    }
                    if let Some(block) = inner
                        .block()
                        .and_then(|node| node.as_block_parameter_node())
                        && let Some(name) = block.name()
                    {
                        names.insert(String::from_utf8_lossy(name.as_slice()).to_string());
                    }
                }
            }
            Node::RequiredParameterNode { .. } | Node::OptionalParameterNode { .. } => {
                if let Some(name) = Self::extract_param_name(node) {
                    names.insert(name);
                }
            }
            Node::RestParameterNode { .. } => {
                let rest = node
                    .as_rest_parameter_node()
                    .expect("must be RestParameterNode");
                if let Some(name) = rest.name() {
                    names.insert(String::from_utf8_lossy(name.as_slice()).to_string());
                }
            }
            Node::MultiTargetNode { .. } => {
                let mt = node
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                for left in mt.lefts().iter() {
                    Self::collect_block_param_names(&left, names);
                }
                if let Some(rest) = mt.rest()
                    && !matches!(rest, Node::ImplicitRestNode { .. })
                {
                    Self::collect_block_param_names(&rest, names);
                }
                for right in mt.rights().iter() {
                    Self::collect_block_param_names(&right, names);
                }
            }
            Node::SplatNode { .. } => {
                let splat = node.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    Self::collect_block_param_names(&expr, names);
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn block_has_only_plain_required_params(
        params_node: &Node<'_>,
    ) -> bool {
        params_node
            .as_block_parameters_node()
            .and_then(|bp| bp.parameters())
            .is_some_and(|inner| {
                inner
                    .requireds()
                    .iter()
                    .all(|required| matches!(required, Node::RequiredParameterNode { .. }))
                    && inner.optionals().is_empty()
                    && inner.posts().is_empty()
                    && inner.rest().is_none()
                    && inner.keywords().is_empty()
                    && inner.keyword_rest().is_none()
                    && inner.block().is_none()
            })
    }

    pub(in crate::inference) fn bind_block_param_types(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        param_types: &[Type],
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let param_types = self.separately_yielded_param_types(params_node, param_types);
        let param_types = param_types.as_ref();
        if let Some(bp) = params_node.as_block_parameters_node()
            && let Some(inner) = bp.parameters()
        {
            let required_count = inner.requireds().iter().count();
            let optional_count = inner.optionals().iter().count();
            let post_count = inner.posts().iter().count();
            let has_rest = inner.rest().is_some()
                && inner
                    .rest()
                    .is_none_or(|rest| !matches!(rest, Node::ImplicitRestNode { .. }));
            let leading_count = required_count + optional_count;
            // A lone `*rest` takes one yielded value whole; it splats only beside other params.
            let needs_single_expand = param_types.len() == 1
                && (leading_count + post_count > 1
                    || (has_rest && leading_count + post_count > 0)
                    || inner
                        .requireds()
                        .iter()
                        .any(|required| matches!(required, Node::MultiTargetNode { .. }))
                    || inner
                        .posts()
                        .iter()
                        .any(|post| matches!(post, Node::MultiTargetNode { .. })));
            let base = if needs_single_expand {
                param_types.first().cloned().unwrap_or(Type::Untyped)
            } else {
                Type::Tuple(param_types.to_vec())
            };
            let base = self.resolve_receiver_method_refs_for_destructuring(&base);

            let has_single_leading_multi_target = required_count == 1
                && optional_count == 0
                && post_count == 0
                && !has_rest
                && inner
                    .requireds()
                    .iter()
                    .next()
                    .is_some_and(|required| matches!(required, Node::MultiTargetNode { .. }));

            for (i, required) in inner.requireds().iter().enumerate() {
                let ty = if has_single_leading_multi_target && i == 0 {
                    base.clone()
                } else {
                    let (present, may_be_missing) =
                        Self::destructured_leading_slot(&base, i, leading_count, post_count);
                    Self::materialize_destructured_slot(present, may_be_missing, Type::Nil)
                };
                Self::assign_block_param_target(&required, ty, scope);
            }

            for (i, optional) in inner.optionals().iter().enumerate() {
                let default_ty = if let Node::OptionalParameterNode { .. } = optional {
                    let opt = optional
                        .as_optional_parameter_node()
                        .expect("must be OptionalParameterNode");
                    self.infer_param_default_type(class_name, &opt.value(), parse_result, scope)
                } else {
                    Type::Untyped
                };
                let (present, may_be_missing) = Self::destructured_leading_slot(
                    &base,
                    required_count + i,
                    leading_count,
                    post_count,
                );
                let ty = Self::materialize_destructured_slot(present, may_be_missing, default_ty);
                Self::assign_block_param_target(&optional, ty, scope);
            }

            if let Some(rest) = inner.rest()
                && !matches!(rest, Node::ImplicitRestNode { .. })
            {
                let rest_ty = Self::destructured_rest_type(&base, leading_count, post_count);
                Self::assign_block_param_target(&rest, rest_ty, scope);
            }

            for (i, post) in inner.posts().iter().enumerate() {
                let (present, may_be_missing) =
                    Self::destructured_trailing_slot(&base, i, required_count, post_count);
                let ty = Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
                Self::assign_block_param_target(&post, ty, scope);
            }

            Self::bind_block_proc_param(&inner, scope);
        }
    }

    fn bind_block_proc_param(params: &ruby_prism::ParametersNode<'_>, scope: &mut Scope) {
        if let Some(name) = params
            .block()
            .and_then(|block| block.as_block_parameter_node()?.name())
        {
            scope.set(&String::from_utf8_lossy(name.as_slice()), Type::Untyped);
        }
    }

    /// Binds every parameter of a block to the yielded types. A keyword parameter that
    /// `keyword_param_types` does not describe takes the type of its default.
    pub(in crate::inference) fn bind_call_block_params(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        param_types: &[Type],
        keyword_param_types: Option<&RbsBlockKeywordParamTypes>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let param_types = self.separately_yielded_param_types(params_node, param_types);
        let param_types = param_types.as_ref();
        if let Some(np) = params_node.as_numbered_parameters_node() {
            for i in 0..(np.maximum() as usize) {
                let ty = param_types.get(i).cloned().unwrap_or(Type::Untyped);
                scope.set(&format!("_{}", i + 1), ty);
            }
        } else if params_node.as_it_parameters_node().is_some() {
            let ty = param_types.first().cloned().unwrap_or(Type::Untyped);
            scope.set("it", ty);
        } else {
            self.bind_block_param_types(class_name, params_node, param_types, parse_result, scope);
            self.bind_block_keyword_param_types(
                class_name,
                params_node,
                keyword_param_types.unwrap_or(&RbsBlockKeywordParamTypes::default()),
                parse_result,
                scope,
            );
        }
    }

    pub(in crate::inference) fn bind_call_block_param_types(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        param_types: &[Type],
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        self.bind_call_block_params(
            class_name,
            params_node,
            param_types,
            None,
            parse_result,
            scope,
        );
    }

    /// Binds the parameters of a block whose receiver is not known yet: each one is `untyped`,
    /// like a plain name, and a `*rest` is an array of any length. A later walk with the known
    /// receiver binds the real types, so this walk must leave no argument evidence behind.
    pub(in crate::inference) fn bind_unknown_block_params(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(inner) = params_node
            .as_block_parameters_node()
            .and_then(|bp| bp.parameters())
        else {
            self.bind_call_block_param_types(class_name, params_node, &[], parse_result, scope);
            return;
        };
        for target in inner
            .requireds()
            .iter()
            .chain(inner.optionals().iter())
            .chain(inner.rest())
            .chain(inner.posts().iter())
        {
            Self::bind_unknown_block_param_target(&target, scope);
        }
        Self::bind_block_proc_param(&inner, scope);
        let unknown_keywords = RbsBlockKeywordParamTypes {
            named: HashMap::new(),
            rest: Some(Type::Untyped),
        };
        self.bind_block_keyword_param_types(
            class_name,
            params_node,
            &unknown_keywords,
            parse_result,
            scope,
        );
    }

    /// Binds the parameters of a block to what `call` gives it. No definition seen so far
    /// answers that call, so each parameter is a reference that the definition answers once
    /// it is known. A block with one plain parameter gets the first yielded value; any other
    /// block destructures the yielded values by the block rules. A `*rest` is an array of
    /// any length.
    pub(in crate::inference) fn bind_block_params_to_yield(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        call: Type,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if let Some(numbered) = params_node.as_numbered_parameters_node() {
            let count = numbered.maximum() as usize;
            let yielded = Type::BlockYieldRef(Box::new(call), count > 1);
            for index in 0..count {
                let ty = if count == 1 {
                    yielded.clone()
                } else {
                    Type::PatternIndexRef(Box::new(yielded.clone()), index)
                };
                scope.set(&format!("_{}", index + 1), ty);
            }
            return;
        }
        let takes_one = params_node.as_it_parameters_node().is_some()
            || params_node
                .as_block_parameters_node()
                .and_then(|block_params| block_params.parameters())
                .is_some_and(|params| {
                    let mut requireds = params.requireds().iter();
                    matches!(requireds.next(), Some(Node::RequiredParameterNode { .. }))
                        && requireds.next().is_none()
                        && params.optionals().iter().next().is_none()
                        && params.rest().is_none()
                        && params.posts().iter().next().is_none()
                        && params.keywords().iter().next().is_none()
                        && params.keyword_rest().is_none()
                });
        self.bind_call_block_params(
            class_name,
            params_node,
            &[Type::BlockYieldRef(Box::new(call), !takes_one)],
            Some(&RbsBlockKeywordParamTypes {
                named: HashMap::new(),
                rest: Some(Type::Untyped),
            }),
            parse_result,
            scope,
        );
        if let Some(rest) = params_node
            .as_block_parameters_node()
            .and_then(|block_params| block_params.parameters()?.rest())
            && !matches!(rest, Node::ImplicitRestNode { .. })
        {
            Self::assign_block_param_target(&rest, Type::Array(None), scope);
        }
    }

    /// The reference a call without a receiver leaves for its definition, as the call's own
    /// value does.
    pub(in crate::inference) fn self_block_call_reference(
        class_name: &str,
        method_name: &str,
        scope: &Scope,
    ) -> Type {
        let method = Sym::new(method_name);
        match &scope.self_override {
            Some(self_type) => Type::ReceiverMethodRef(Box::new(self_type.clone()), method),
            None if scope.singleton_dispatch => {
                Type::ReceiverMethodRef(Box::new(Type::Singleton(Sym::new(class_name))), method)
            }
            None => Type::MethodReturnRef(Sym::new(class_name), method),
        }
    }

    /// The call whose definition a block's parameters wait on: a method of a class known by
    /// name that no definition seen so far answers, so another file may define it.
    pub(in crate::inference) fn block_call_waiting_for_definition(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        let receiver = self.try_resolve_receiver_inline(class_name, receiver_type);
        self.call_waits_for_definition(&receiver, method_name)
            .then(|| Type::ReceiverMethodRef(Box::new(receiver), Sym::new(method_name)))
    }

    /// Whether the receiver's class is known by name and no definition seen so far has the
    /// method.
    pub(in crate::inference) fn call_waits_for_definition(
        &mut self,
        receiver: &Type,
        method_name: &str,
    ) -> bool {
        if !Self::is_concrete(receiver) {
            return false;
        }
        let Some(class_name) = self.type_to_class_name(receiver) else {
            return false;
        };
        self.ensure_class_available(&class_name);
        self.registry
            .resolve_method_call_owners(
                &class_name,
                method_name,
                matches!(receiver, Type::Singleton(_)),
            )
            .is_empty()
    }

    fn bind_unknown_block_param_target(target: &Node<'_>, scope: &mut Scope) {
        match target {
            Node::MultiTargetNode { .. } => {
                let multi = target
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                for part in multi
                    .lefts()
                    .iter()
                    .chain(multi.rest())
                    .chain(multi.rights().iter())
                {
                    Self::bind_unknown_block_param_target(&part, scope);
                }
            }
            Node::RestParameterNode { .. } | Node::SplatNode { .. } => {
                Self::assign_block_param_target(target, Type::Array(None), scope);
            }
            _ => Self::assign_block_param_target(target, Type::Untyped, scope),
        }
    }

    pub(in crate::inference) fn bind_block_keyword_param_types(
        &mut self,
        class_name: &str,
        params_node: &Node<'_>,
        keyword_param_types: &RbsBlockKeywordParamTypes,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(bp) = params_node.as_block_parameters_node() else {
            return;
        };
        let Some(inner) = bp.parameters() else {
            return;
        };

        for param in inner.keywords().iter() {
            if let Some((name, _, _, _)) = Self::extract_method_keyword_hover_target(&param) {
                let ty = keyword_param_types
                    .named
                    .get(&name)
                    .cloned()
                    .or_else(|| keyword_param_types.rest.clone())
                    .unwrap_or_else(|| {
                        if let Node::OptionalKeywordParameterNode { .. } = &param {
                            let kw = param
                                .as_optional_keyword_parameter_node()
                                .expect("must be OptionalKeywordParameterNode");
                            self.infer_param_default_type(
                                class_name,
                                &kw.value(),
                                parse_result,
                                scope,
                            )
                        } else {
                            Type::Untyped
                        }
                    });
                scope.set(&name, ty);
            }
        }

        if let Some(keyword_rest) = inner.keyword_rest()
            && let Some((name, _, _, _)) =
                Self::extract_method_keyword_rest_hover_target(&keyword_rest)
        {
            let value_type = keyword_param_types.rest.clone().unwrap_or(Type::Untyped);
            scope.set(
                &name,
                Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(value_type))),
            );
        }
    }

    fn assign_block_param_target(target: &Node<'_>, ty: Type, scope: &mut Scope) {
        match target {
            Node::RequiredParameterNode { .. } | Node::OptionalParameterNode { .. } => {
                if let Some(name) = Self::extract_param_name(target) {
                    scope.set(&name, ty);
                }
            }
            Node::RestParameterNode { .. } => {
                let rest = target
                    .as_rest_parameter_node()
                    .expect("must be RestParameterNode");
                if let Some(name) = rest.name() {
                    scope.set(&String::from_utf8_lossy(name.as_slice()), ty);
                }
            }
            Node::MultiTargetNode { .. } => {
                let mt = target
                    .as_multi_target_node()
                    .expect("must be MultiTargetNode");
                let left_count = mt.lefts().iter().count();
                let right_count = mt.rights().iter().count();

                for (i, left) in mt.lefts().iter().enumerate() {
                    let (present, may_be_missing) =
                        Self::destructured_leading_slot(&ty, i, left_count, right_count);
                    let sub_ty =
                        Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
                    Self::assign_block_param_target(&left, sub_ty, scope);
                }

                if let Some(rest) = mt.rest()
                    && !matches!(rest, Node::ImplicitRestNode { .. })
                {
                    let rest_ty = Self::destructured_rest_type(&ty, left_count, right_count);
                    Self::assign_block_param_target(&rest, rest_ty, scope);
                }

                for (i, right) in mt.rights().iter().enumerate() {
                    let (present, may_be_missing) =
                        Self::destructured_trailing_slot(&ty, i, left_count, right_count);
                    let sub_ty =
                        Self::materialize_destructured_slot(present, may_be_missing, Type::Nil);
                    Self::assign_block_param_target(&right, sub_ty, scope);
                }
            }
            Node::SplatNode { .. } => {
                let splat = target.as_splat_node().expect("must be SplatNode");
                if let Some(expr) = splat.expression() {
                    Self::assign_block_param_target(&expr, ty, scope);
                }
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn bind_destructured_param_target(
        target: &Node<'_>,
        base: Type,
        scope: &mut Scope,
    ) {
        Self::assign_block_param_target(target, base, scope);
    }

    fn merge_destructured_present(current: Option<Type>, next: Option<Type>) -> Option<Type> {
        match (current, next) {
            (Some(current), Some(next)) => {
                Some(Type::from_type_vec_preserve_untyped(vec![current, next]))
            }
            (Some(current), None) => Some(current),
            (None, Some(next)) => Some(next),
            (None, None) => None,
        }
    }

    pub(in crate::inference) fn destructured_leading_slot(
        ty: &Type,
        index: usize,
        _leading_count: usize,
        trailing_count: usize,
    ) -> (Option<Type>, bool) {
        match ty {
            Type::Tuple(elems) => {
                let leading_end = elems.len().saturating_sub(trailing_count);
                if index < leading_end {
                    let elem = elems.get(index).expect("index must be within leading_end");
                    (Some(elem.clone()), false)
                } else {
                    (None, true)
                }
            }
            Type::Array(Some(inner)) => (Some(inner.as_ref().clone()), true),
            Type::Array(None) => (Some(Type::Untyped), true),
            Type::Union(parts) => {
                let mut present = None;
                let mut may_be_missing = false;
                for part in parts {
                    let (part_present, part_missing) = Self::destructured_leading_slot(
                        part,
                        index,
                        _leading_count,
                        trailing_count,
                    );
                    present = Self::merge_destructured_present(present, part_present);
                    may_be_missing |= part_missing;
                }
                (present, may_be_missing)
            }
            other => {
                if Self::destructuring_base_shape_unknown(other) {
                    (
                        Some(Type::PatternIndexRef(Box::new(other.clone()), index)),
                        false,
                    )
                } else if index == 0 {
                    (Some(other.clone()), false)
                } else {
                    (None, true)
                }
            }
        }
    }

    pub(in crate::inference) fn destructured_trailing_slot(
        ty: &Type,
        index: usize,
        required_leading_count: usize,
        trailing_count: usize,
    ) -> (Option<Type>, bool) {
        match ty {
            Type::Tuple(elems) => {
                let Some(start) = elems.len().checked_sub(trailing_count) else {
                    return (None, true);
                };
                let slot_index = start + index;
                if slot_index < elems.len() && start >= required_leading_count {
                    (Some(elems[slot_index].clone()), false)
                } else {
                    (None, true)
                }
            }
            Type::Array(Some(inner)) => (Some(inner.as_ref().clone()), true),
            Type::Array(None) => (Some(Type::Untyped), true),
            Type::Union(parts) => {
                let mut present = None;
                let mut may_be_missing = false;
                for part in parts {
                    let (part_present, part_missing) = Self::destructured_trailing_slot(
                        part,
                        index,
                        required_leading_count,
                        trailing_count,
                    );
                    present = Self::merge_destructured_present(present, part_present);
                    may_be_missing |= part_missing;
                }
                (present, may_be_missing)
            }
            other => {
                if Self::destructuring_base_shape_unknown(other) {
                    let from_end = trailing_count.saturating_sub(1).saturating_sub(index);
                    (
                        Some(Type::PatternTrailingRef(Box::new(other.clone()), from_end)),
                        false,
                    )
                } else {
                    let slot_index = 1usize.saturating_sub(trailing_count) + index;
                    if trailing_count > 0 && slot_index == 0 && slot_index >= required_leading_count
                    {
                        (Some(other.clone()), false)
                    } else {
                        (None, true)
                    }
                }
            }
        }
    }

    pub(in crate::inference) fn destructuring_base_shape_unknown(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Untyped
                | Type::Todo
                | Type::Top
                | Type::Void
                | Type::SelfType
                | Type::InstanceType
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::IvarRef(_)
                | Type::GlobalVariableRef(_)
                | Type::MethodReturnRef(_, _)
                | Type::BlockCallRef(..)
                | Type::ReceiverMethodRef(_, _)
                | Type::DeferredSafeNavigation(_, _)
                | Type::BlockReturnRef
                | Type::PatternIndexRef(_, _)
                | Type::PatternRestRef(_)
                | Type::PatternTrailingRef(_, _)
                | Type::BlockYieldRef(_, _)
                | Type::PatternKeyRef(_, _)
                | Type::PatternKeyRestRef(_, _)
                | Type::SplatRef(_)
        )
    }

    pub(in crate::inference) fn materialize_destructured_slot(
        present: Option<Type>,
        may_be_missing: bool,
        missing_type: Type,
    ) -> Type {
        match (present, may_be_missing) {
            (Some(present), true) => {
                Type::from_type_vec_preserve_untyped(vec![present, missing_type])
            }
            (Some(present), false) => present,
            (None, true) => missing_type,
            (None, false) => Type::Nil,
        }
    }

    pub(in crate::inference) fn destructured_rest_type(
        ty: &Type,
        left_count: usize,
        right_count: usize,
    ) -> Type {
        match ty {
            Type::Tuple(elems) => {
                let end = elems.len().saturating_sub(right_count);
                if left_count >= end {
                    Type::Tuple(Vec::new())
                } else {
                    Type::Tuple(elems[left_count..end].to_vec())
                }
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(inner.as_ref().clone()))),
            Type::Array(None) => Type::Array(None),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| Self::destructured_rest_type(part, left_count, right_count))
                    .collect(),
            ),
            other => {
                if Self::destructuring_base_shape_unknown(other) {
                    Type::PatternRestRef(Box::new(other.clone()))
                } else if left_count == 0 && right_count == 0 {
                    Type::Tuple(vec![other.clone()])
                } else {
                    Type::Tuple(Vec::new())
                }
            }
        }
    }

    pub(in crate::inference) fn extract_param_name(node: &Node<'_>) -> Option<String> {
        match node {
            Node::RequiredParameterNode { .. } => {
                let req = node
                    .as_required_parameter_node()
                    .expect("must be RequiredParameterNode");
                Some(String::from_utf8_lossy(req.name().as_slice()).to_string())
            }
            Node::OptionalParameterNode { .. } => {
                let opt = node
                    .as_optional_parameter_node()
                    .expect("must be OptionalParameterNode");
                Some(String::from_utf8_lossy(opt.name().as_slice()).to_string())
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn record_named_block_param_hover_snapshots(
        &mut self,
        class_name: &str,
        scope: &Scope,
        params: &[(String, usize, usize)],
        block_scope: &Scope,
        source: &[u8],
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        for (name, start, end) in params {
            let ty = block_scope.get(name).cloned().unwrap_or(Type::Untyped);
            self.push_hover_snapshot(HoverSnapshot {
                start: *start,
                end: *end,
                name: name.clone(),
                target: HoverTarget::Value(ty),
                class_context: class_name.to_string(),
                method_context: scope.method_name.clone(),
                method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
            });
            self.push_source_definition_snapshot(*start, *end, offset_to_location(source, *start));
        }
    }

    pub(in crate::inference) fn set_named_block_param_definition_locations(
        scope: &mut Scope,
        params: &[(String, usize, usize)],
        source: &[u8],
    ) {
        for (name, start, _) in params {
            if scope.get(name).is_some() {
                scope.set_definition(name, offset_to_location(source, *start));
            }
        }
    }

    pub(in crate::inference) fn extract_block_required_param_infos_from_source(
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> Vec<(String, usize, usize)> {
        let header_end = block
            .body()
            .map(|body| body.location().start_offset())
            .unwrap_or_else(|| block.location().end_offset());
        let header_bytes = match parse_result
            .source()
            .get(block.location().start_offset()..header_end)
        {
            Some(bytes) => bytes,
            None => return Vec::new(),
        };
        let header = String::from_utf8_lossy(header_bytes);
        let Some(open_rel) = header.find('|') else {
            return Vec::new();
        };
        let after_open = &header[open_rel + 1..];
        let Some(close_inner_rel) = after_open.find('|') else {
            return Vec::new();
        };
        let inner = &after_open[..close_inner_rel];
        let inner = inner.split(';').next().unwrap_or(inner);
        let mut results = Vec::new();
        let mut search_from = 0usize;
        for raw_part in inner.split(',') {
            let trimmed = raw_part.trim();
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            {
                continue;
            }
            let Some(rel) = inner[search_from..].find(trimmed) else {
                continue;
            };
            let start = block.location().start_offset() + open_rel + 1 + search_from + rel;
            let end = start + trimmed.len();
            results.push((trimmed.to_string(), start, end));
            search_from += rel + trimmed.len();
        }
        results
    }

    pub(in crate::inference) fn infer_block_return_with_param_types(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        param_types: &[Type],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Type, Option<Type>) {
        let (return_type, control_type, _) = self.infer_block_return_with_scope_and_param_types(
            class_name,
            block,
            param_types,
            parse_result,
            scope,
        );
        (return_type, control_type)
    }

    pub(in crate::inference) fn infer_block_return_with_scope_and_param_types(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        param_types: &[Type],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Type, Option<Type>, Scope) {
        self.infer_block_return_in_block_scope(
            class_name,
            block,
            Some(param_types),
            parse_result,
            scope,
        )
    }

    /// Walks a block whose yielded values are unknown.
    pub(in crate::inference) fn infer_block_return_with_unknown_params(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Type, Option<Type>) {
        let (return_type, control_type, _) =
            self.infer_block_return_in_block_scope(class_name, block, None, parse_result, scope);
        (return_type, control_type)
    }

    /// `param_types` is `None` when the yielded values are unknown.
    fn infer_block_return_in_block_scope(
        &mut self,
        class_name: &str,
        block: &ruby_prism::BlockNode<'_>,
        param_types: Option<&[Type]>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Type, Option<Type>, Scope) {
        let param_types = param_types.map(|param_types| match block.parameters() {
            Some(params) => self.separately_yielded_param_types(&params, param_types),
            None => std::borrow::Cow::Borrowed(param_types),
        });
        let param_types = param_types.as_deref();
        let param_type_at = |index: usize| {
            param_types
                .and_then(|param_types| param_types.get(index))
                .cloned()
                .unwrap_or(Type::Untyped)
        };
        let mut block_scope = scope.fork_for_block();
        let named_requireds =
            Self::extract_block_required_param_infos_from_source(block, parse_result);
        let has_only_plain_required_params = block
            .parameters()
            .is_some_and(|params| Self::block_has_only_plain_required_params(&params));

        if has_only_plain_required_params && !named_requireds.is_empty() {
            for (i, (name, _, _)) in named_requireds.iter().enumerate() {
                block_scope.set(name, param_type_at(i));
            }
            Self::set_named_block_param_definition_locations(
                &mut block_scope,
                &named_requireds,
                parse_result.source(),
            );
            self.record_named_block_param_hover_snapshots(
                class_name,
                scope,
                &named_requireds,
                &block_scope,
                parse_result.source(),
            );
        } else if let Some(params_node) = block.parameters() {
            match param_types {
                Some(param_types) => self.bind_call_block_param_types(
                    class_name,
                    &params_node,
                    param_types,
                    parse_result,
                    &mut block_scope,
                ),
                None => self.bind_unknown_block_params(
                    class_name,
                    &params_node,
                    parse_result,
                    &mut block_scope,
                ),
            }
        } else if self.supports_it_parameter() {
            block_scope.set("it", param_type_at(0));
        }

        let return_type = if let Some(body) = block.body() {
            self.infer_body_return_type(class_name, &body, parse_result, &mut block_scope)
        } else {
            Type::Nil
        };
        let control_type = if block_scope.break_types.is_empty() {
            None
        } else {
            Some(Self::merge_reachable_types(block_scope.break_types.clone()))
        };
        (return_type, control_type, block_scope)
    }
}
