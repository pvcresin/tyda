//! Argument types of calls, including keywords and splats.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    /// Starts tracking which argument expressions of `call_node` are inferred. Returns false
    /// when the call has none.
    pub(in crate::inference) fn begin_argument_watch(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> bool {
        let first = self.argument_watch.len();
        Self::for_each_argument_expression(call_node, &mut |expr| {
            let location = expr.location();
            self.argument_watch
                .push((location.start_offset(), location.end_offset(), false));
        });
        if self.argument_watch.len() == first {
            return false;
        }
        self.argument_watch_frames
            .push((first, Self::source_address(parse_result)));
        true
    }

    pub(in crate::inference) fn mark_argument_inferred(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let Some(&(first, source)) = self.argument_watch_frames.last() else {
            return;
        };
        // Offsets from another source (a re-parsed definition) name other expressions.
        if source != Self::source_address(parse_result) {
            return;
        }
        let location = node.location();
        let span = (location.start_offset(), location.end_offset());
        for entry in &mut self.argument_watch[first..] {
            if (entry.0, entry.1) == span {
                entry.2 = true;
            }
        }
    }

    /// Stops the watch `begin_argument_watch` started and, when `infer_missed` is set, infers
    /// the argument expressions nothing inferred. Ruby evaluates every argument, so a result
    /// computed without some of them still records their call sites and diagnostics.
    pub(in crate::inference) fn end_argument_watch(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        infer_missed: bool,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let Some(&(first, _)) = self.argument_watch_frames.last() else {
            return;
        };
        if infer_missed {
            let mut index = first;
            Self::for_each_argument_expression(call_node, &mut |expr| {
                let inferred = self.argument_watch.get(index).is_none_or(|entry| entry.2);
                index += 1;
                if !inferred {
                    self.infer_node_type(class_name, &expr, parse_result, scope);
                }
            });
        }
        self.argument_watch_frames.pop();
        self.argument_watch.truncate(first);
    }

    /// Infers every argument expression of a call whose result needs none of them.
    pub(in crate::inference) fn infer_argument_expressions(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        class_name: &str,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        Self::for_each_argument_expression(call_node, &mut |expr| {
            self.infer_node_type(class_name, &expr, parse_result, scope);
        });
    }

    fn source_address(parse_result: &ParseResult<'_>) -> usize {
        parse_result.source().as_ptr().addr()
    }

    /// The expressions a call's arguments evaluate, in order: positional values, splatted
    /// values, the keys and values of a keyword hash, and a block argument.
    fn for_each_argument_expression<'pr>(
        call_node: &ruby_prism::CallNode<'pr>,
        f: &mut impl FnMut(Node<'pr>),
    ) {
        if let Some(args) = call_node.arguments() {
            for arg in args.arguments().iter() {
                match &arg {
                    Node::KeywordHashNode { .. } => {
                        let hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                        for elem in hash.elements().iter() {
                            if let Some(assoc) = elem.as_assoc_node() {
                                let value = assoc.value();
                                // `key:` without a value shares the key's span.
                                if !matches!(value, Node::ImplicitNode { .. }) {
                                    f(assoc.key());
                                }
                                f(value);
                            } else if let Some(value) =
                                elem.as_assoc_splat_node().and_then(|splat| splat.value())
                            {
                                f(value);
                            }
                        }
                    }
                    Node::SplatNode { .. } => {
                        if let Some(expr) = arg.as_splat_node().and_then(|splat| splat.expression())
                        {
                            f(expr);
                        }
                    }
                    Node::ForwardingArgumentsNode { .. } => {}
                    _ => f(arg),
                }
            }
        }
        if let Some(expr) = call_node
            .block()
            .and_then(|block| block.as_block_argument_node())
            .and_then(|block| block.expression())
        {
            f(expr);
        }
    }

    pub(in crate::inference) fn collect_call_arg_types_with_kw(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> (Vec<Type>, HashMap<String, Type>) {
        let call_node = node.as_call_node().expect("must be CallNode");
        self.collect_call_arg_types_with_kw_skip(&call_node, parse_result, class_name, scope, 0)
    }

    pub(in crate::inference) fn collect_call_arg_types_with_kw_skip(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
        skip_positionals: usize,
    ) -> (Vec<Type>, HashMap<String, Type>) {
        let args = self.collect_call_args_with_kw_skip(
            call_node,
            parse_result,
            class_name,
            scope,
            skip_positionals,
        );
        (args.positional, args.keywords)
    }

    pub(in crate::inference) fn collect_call_args_with_kw_skip(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
        skip_positionals: usize,
    ) -> CollectedCallArgs {
        let mut positional_types = Vec::new();
        let mut open_splat = None;
        let mut kw_types = HashMap::new();
        if let Some(args) = call_node.arguments() {
            for (index, arg) in args.arguments().iter().enumerate() {
                if index < skip_positionals {
                    continue;
                }
                match &arg {
                    Node::KeywordHashNode { .. } => {
                        let kw_hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                        if let Some(positional_hash) = self.keyword_hash_as_positional_hash(
                            class_name,
                            &kw_hash,
                            parse_result,
                            scope,
                        ) {
                            positional_types.push(positional_hash);
                        } else {
                            kw_types.extend(self.collect_keyword_arg_types_from_hash(
                                class_name,
                                &kw_hash,
                                parse_result,
                                scope,
                            ));
                        }
                    }
                    Node::SplatNode { .. } => {
                        let splat = arg.as_splat_node().expect("must be SplatNode");
                        if let Some(expr) = splat.expression() {
                            let inner =
                                self.infer_node_type(class_name, &expr, parse_result, scope);
                            self.push_splat_arg_types(
                                &inner,
                                &mut positional_types,
                                &mut open_splat,
                            );
                        }
                    }
                    Node::ForwardingArgumentsNode { .. } => {
                        if let Some(rest) = &scope.forwarding_rest {
                            match rest.as_ref() {
                                Type::Tuple(elems) => {
                                    positional_types.extend(elems.iter().cloned());
                                }
                                Type::Array(Some(elem)) => {
                                    positional_types.push(elem.as_ref().clone());
                                }
                                other => positional_types.push(other.clone()),
                            }
                        }
                        if let Some(kw) = &scope.forwarding_kw {
                            match kw {
                                Type::Record(fields) => {
                                    for field in fields {
                                        if let RecordKey::Symbol(name) = &field.key {
                                            kw_types.insert(name.clone(), field.value.clone());
                                        }
                                    }
                                }
                                Type::Hash(_, Some(value)) => {
                                    kw_types.insert("*".to_string(), value.as_ref().clone());
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => positional_types.push(self.infer_node_type(
                        class_name,
                        &arg,
                        parse_result,
                        scope,
                    )),
                }
            }
        }
        CollectedCallArgs {
            positional: positional_types,
            keywords: kw_types,
            keyword_rest_shape: None,
            open_splat,
        }
    }

    /// Splat argument elements; the first splat with an unknown count is marked open.
    fn push_splat_arg_types(
        &mut self,
        inner: &Type,
        positional_types: &mut Vec<Type>,
        open_splat: &mut Option<u16>,
    ) {
        // A method's return known only later gives elements known only later; the call site
        // spreads them once the return resolves.
        if open_splat.is_none()
            && matches!(
                inner,
                Type::MethodReturnRef(..) | Type::BlockCallRef(..) | Type::ReceiverMethodRef(..)
            )
            && Type::splat_elements(inner, &mut |ty| self.splat_to_a(ty)).is_none()
        {
            *open_splat = u16::try_from(positional_types.len()).ok();
            // A `SplatRef` holds the list of splatted parts, so the return is one part.
            positional_types.push(Type::SplatRef(Box::new(Type::Tuple(vec![inner.clone()]))));
            return;
        }
        match self.splat_elements(inner) {
            SplatElements::Exact(elems) => positional_types.extend(elems),
            SplatElements::Open(elem) => {
                if open_splat.is_none() {
                    *open_splat = u16::try_from(positional_types.len()).ok();
                }
                positional_types.push(elem);
            }
        }
    }

    fn collect_call_arg_types_with_kw_skip_and_shape(
        &mut self,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
        skip_positionals: usize,
        capture_keyword_rest_shape: bool,
    ) -> CollectedCallArgs {
        let mut positional_types = Vec::new();
        let mut open_splat = None;
        let mut kw_types = HashMap::new();
        let mut shape_variants = capture_keyword_rest_shape.then(|| vec![Vec::new()]);
        let mut shape_supported = true;
        let mut saw_keyword_hash = false;
        let mut deferred_keyword_rest_shape = None;
        if let Some(args) = call_node.arguments() {
            for (index, arg) in args.arguments().iter().enumerate() {
                if index < skip_positionals {
                    continue;
                }
                match &arg {
                    Node::KeywordHashNode { .. } => {
                        let kw_hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                        if let Some(positional_hash) = self.keyword_hash_as_positional_hash(
                            class_name,
                            &kw_hash,
                            parse_result,
                            scope,
                        ) {
                            positional_types.push(positional_hash);
                            shape_supported = false;
                        } else {
                            saw_keyword_hash = true;
                            let had_prior_keyword_types = !kw_types.is_empty();
                            let (types, shape) = self
                                .collect_keyword_arg_types_from_hash_with_shape(
                                    class_name,
                                    &kw_hash,
                                    parse_result,
                                    scope,
                                    capture_keyword_rest_shape,
                                );
                            kw_types.extend(types);
                            if capture_keyword_rest_shape {
                                if let Some(shape) = shape {
                                    if matches!(
                                        &shape,
                                        Type::ParamRef(_) | Type::KeywordParamRef(_)
                                    ) {
                                        if !had_prior_keyword_types
                                            && deferred_keyword_rest_shape.is_none()
                                        {
                                            deferred_keyword_rest_shape = Some(shape);
                                        } else {
                                            shape_supported = false;
                                        }
                                    } else if let Some(variants) =
                                        Self::keyword_record_variants_from_type(&shape)
                                    {
                                        if deferred_keyword_rest_shape.is_some() {
                                            shape_supported = false;
                                            continue;
                                        }
                                        if let Some(shape_variants) = shape_variants.as_mut() {
                                            shape_supported &= Self::merge_keyword_record_variants(
                                                shape_variants,
                                                variants,
                                                false,
                                            );
                                        } else {
                                            shape_supported = false;
                                        }
                                    } else {
                                        shape_supported = false;
                                    }
                                } else {
                                    shape_supported = false;
                                }
                            }
                        }
                    }
                    Node::SplatNode { .. } => {
                        let splat = arg.as_splat_node().expect("must be SplatNode");
                        if let Some(expr) = splat.expression() {
                            let inner =
                                self.infer_node_type(class_name, &expr, parse_result, scope);
                            self.push_splat_arg_types(
                                &inner,
                                &mut positional_types,
                                &mut open_splat,
                            );
                        }
                    }
                    Node::ForwardingArgumentsNode { .. } => {
                        if let Some(rest) = &scope.forwarding_rest {
                            match rest.as_ref() {
                                Type::Tuple(elems) => {
                                    positional_types.extend(elems.iter().cloned());
                                }
                                Type::Array(Some(elem)) => {
                                    positional_types.push(elem.as_ref().clone());
                                }
                                other => positional_types.push(other.clone()),
                            }
                        }
                        if let Some(kw) = &scope.forwarding_kw {
                            match kw {
                                Type::Record(fields) => {
                                    for field in fields {
                                        if let RecordKey::Symbol(name) = &field.key {
                                            kw_types.insert(name.clone(), field.value.clone());
                                        }
                                    }
                                }
                                Type::Hash(_, Some(value)) => {
                                    kw_types.insert("*".to_string(), value.as_ref().clone());
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {
                        positional_types.push(self.infer_node_type(
                            class_name,
                            &arg,
                            parse_result,
                            scope,
                        ));
                    }
                }
            }
        }
        let keyword_rest_shape =
            if capture_keyword_rest_shape && saw_keyword_hash && shape_supported {
                if let Some(shape) = deferred_keyword_rest_shape {
                    Some(Box::new(shape))
                } else {
                    shape_variants
                        .map(|variants| Box::new(Self::keyword_record_variants_type(variants)))
                }
            } else {
                None
            };
        CollectedCallArgs {
            positional: positional_types,
            keywords: kw_types,
            keyword_rest_shape,
            open_splat,
        }
    }

    fn keyword_hash_as_positional_hash(
        &mut self,
        class_name: &str,
        hash: &ruby_prism::KeywordHashNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let elements: Vec<_> = hash.elements().iter().collect();
        let has_non_symbol_key = elements.iter().any(|elem| {
            elem.as_assoc_node().is_some_and(|assoc| {
                Self::node_to_symbol_or_label(&assoc.key(), parse_result).is_none()
            })
        });
        if !has_non_symbol_key {
            return None;
        }
        let mut record_fields: Vec<RecordField> = Vec::new();
        let mut key_types: Vec<Type> = Vec::new();
        let mut value_types: Vec<Type> = Vec::new();
        let mut all_static_keys = true;
        for elem in &elements {
            let Some(assoc) = elem.as_assoc_node() else {
                all_static_keys = false;
                continue;
            };
            let key = assoc.key();
            let value = self.infer_node_type(class_name, &assoc.value(), parse_result, scope);
            match &key {
                Node::StringNode { .. } => {
                    let s = key.as_string_node().expect("must be StringNode");
                    let key_str = String::from_utf8_lossy(s.unescaped()).to_string();
                    Type::merge_into_vec(&mut key_types, Type::LiteralString(key_str.clone()));
                    record_fields.push(RecordField {
                        key: RecordKey::String(key_str),
                        value: value.clone(),
                        optional: false,
                    });
                }
                Node::SymbolNode { .. } => {
                    let s = key.as_symbol_node().expect("must be SymbolNode");
                    let key_name = String::from_utf8_lossy(s.unescaped()).to_string();
                    Type::merge_into_vec(&mut key_types, Type::LiteralSymbol(Sym::new(&key_name)));
                    record_fields.push(RecordField {
                        key: RecordKey::Symbol(key_name),
                        value: value.clone(),
                        optional: false,
                    });
                }
                _ => {
                    all_static_keys = false;
                    let key_ty = self.infer_node_type(class_name, &key, parse_result, scope);
                    Type::merge_into_vec(&mut key_types, key_ty);
                }
            }
            Type::merge_into_vec(&mut value_types, value);
        }
        if all_static_keys && !record_fields.is_empty() {
            Some(Type::Record(record_fields))
        } else {
            Some(Type::Hash(
                Some(Box::new(Type::from_type_vec(key_types))),
                Some(Box::new(Type::from_type_vec(value_types))),
            ))
        }
    }

    pub(in crate::inference) fn collect_keyword_arg_types_from_hash(
        &mut self,
        class_name: &str,
        hash: &ruby_prism::KeywordHashNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> HashMap<String, Type> {
        self.collect_keyword_arg_types_from_hash_with_shape(
            class_name,
            hash,
            parse_result,
            scope,
            false,
        )
        .0
    }

    fn collect_keyword_arg_types_from_hash_with_shape(
        &mut self,
        class_name: &str,
        hash: &ruby_prism::KeywordHashNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        capture_shape: bool,
    ) -> (HashMap<String, Type>, Option<Type>) {
        let mut kw_types = HashMap::new();
        let mut shape_variants = capture_shape.then(|| vec![Vec::new()]);
        let mut deferred_splat_shapes = Vec::new();
        let mut shape_supported = true;
        let mut saw_concrete_splat = false;
        for elem in hash.elements().iter() {
            match &elem {
                Node::AssocNode { .. } => {
                    let assoc = elem.as_assoc_node().expect("must be AssocNode");
                    if capture_shape && !deferred_splat_shapes.is_empty() {
                        shape_supported = false;
                    }
                    let Some(key) = Self::node_to_symbol_or_label(&assoc.key(), parse_result)
                    else {
                        shape_supported = false;
                        continue;
                    };
                    let value =
                        self.infer_node_type(class_name, &assoc.value(), parse_result, scope);
                    kw_types.insert(key.clone(), value.clone());
                    if capture_shape {
                        if let Some(shape_variants) = shape_variants.as_mut() {
                            for fields in shape_variants {
                                Self::merge_keyword_rest_shape_field(
                                    fields,
                                    RecordField {
                                        key: RecordKey::Symbol(key.clone()),
                                        value: value.clone(),
                                        optional: false,
                                    },
                                    false,
                                );
                            }
                        } else {
                            shape_supported = false;
                        }
                    }
                }
                Node::AssocSplatNode { .. } => {
                    let assoc = elem.as_assoc_splat_node().expect("must be AssocSplatNode");
                    let Some(value_node) = assoc.value() else {
                        kw_types.clear();
                        shape_supported = false;
                        continue;
                    };
                    let value_type = if capture_shape {
                        self.keyword_splat_type_from_expression(
                            class_name,
                            &value_node,
                            parse_result,
                            scope,
                        )
                    } else {
                        Some(self.infer_node_type(class_name, &value_node, parse_result, scope))
                    };
                    let Some(value_type) = value_type else {
                        kw_types.clear();
                        shape_supported = false;
                        continue;
                    };
                    // Only a record says which value each key holds; a `Hash[K, V]` mixes the
                    // values of all keys, so it is no evidence for a single keyword.
                    let splat_variants = Self::keyword_record_variants_from_type(&value_type);
                    let splat_fields = splat_variants
                        .as_ref()
                        .and_then(|_| Self::keyword_fields_from_splat_type(&value_type));
                    let (Some(splat_variants), Some(splat_fields)) = (splat_variants, splat_fields)
                    else {
                        if capture_shape
                            && matches!(&value_type, Type::ParamRef(_) | Type::KeywordParamRef(_))
                        {
                            let explicit_fields_match_splat = kw_types.iter().all(|(name, ty)| {
                                matches!(ty, Type::PatternKeyRef(subject, key)
                                    if subject.as_ref() == &value_type
                                        && matches!(key.as_ref(), RecordKey::Symbol(field) if field == name))
                            });
                            if shape_supported
                                && !saw_concrete_splat
                                && deferred_splat_shapes.is_empty()
                                && explicit_fields_match_splat
                            {
                                deferred_splat_shapes.push(value_type);
                            } else {
                                shape_supported = false;
                            }
                        } else {
                            kw_types.clear();
                            shape_supported = false;
                            let (known_fields, _) = self.keyword_splat_known_fields(
                                class_name,
                                &value_node,
                                parse_result,
                                scope,
                            );
                            for field in known_fields {
                                if let RecordKey::Symbol(name) = field.key {
                                    kw_types.insert(name, field.value);
                                }
                            }
                        }
                        continue;
                    };
                    if capture_shape {
                        saw_concrete_splat = true;
                        if let Some(shape_variants) = shape_variants.as_mut() {
                            shape_supported &= Self::merge_keyword_record_variants(
                                shape_variants,
                                splat_variants,
                                true,
                            );
                        } else {
                            shape_supported = false;
                        }
                    }
                    for field in splat_fields {
                        if let RecordKey::Symbol(name) = field.key {
                            kw_types.insert(name.clone(), field.value.clone());
                        }
                    }
                }
                _ => shape_supported = false,
            }
        }
        let shape = if capture_shape && !deferred_splat_shapes.is_empty() {
            if shape_supported && deferred_splat_shapes.len() == 1 && !saw_concrete_splat {
                deferred_splat_shapes.pop()
            } else {
                None
            }
        } else if capture_shape && shape_supported {
            shape_variants.map(Self::keyword_record_variants_type)
        } else {
            None
        };
        (kw_types, shape)
    }

    fn merge_keyword_record_variants(
        variants: &mut Vec<Vec<RecordField>>,
        additions: Vec<Vec<RecordField>>,
        from_splat: bool,
    ) -> bool {
        let Some(variant_count) = variants.len().checked_mul(additions.len()) else {
            return false;
        };
        if variant_count > Type::UNION_CARDINALITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
            return false;
        }
        let mut merged = Vec::with_capacity(variant_count);
        for fields in variants.iter() {
            for addition in &additions {
                let mut merged_fields = fields.clone();
                for field in addition {
                    Self::merge_keyword_rest_shape_field(
                        &mut merged_fields,
                        field.clone(),
                        from_splat,
                    );
                }
                merged.push(merged_fields);
            }
        }
        *variants = merged;
        true
    }

    fn keyword_record_variants_type(variants: Vec<Vec<RecordField>>) -> Type {
        Type::from_type_vec_preserve_untyped(variants.into_iter().map(Type::Record).collect())
    }

    pub(in crate::inference) fn keyword_record_variants_from_type(
        ty: &Type,
    ) -> Option<Vec<Vec<RecordField>>> {
        match ty {
            Type::Record(fields) => fields
                .iter()
                .all(|field| matches!(&field.key, RecordKey::Symbol(_)))
                .then(|| vec![fields.clone()]),
            Type::Union(parts) => {
                let mut variants = Vec::new();
                for part in parts {
                    variants.extend(Self::keyword_record_variants_from_type(part)?);
                }
                (!variants.is_empty()).then_some(variants)
            }
            _ => None,
        }
    }

    fn merge_keyword_rest_shape_field(
        fields: &mut Vec<RecordField>,
        field: RecordField,
        from_splat: bool,
    ) {
        if let Some(existing) = fields.iter_mut().find(|existing| existing.key == field.key) {
            existing.value = existing.value.clone().union_with(field.value);
            if from_splat {
                existing.optional &= field.optional;
            } else {
                existing.optional = false;
            }
        } else {
            fields.push(field);
        }
    }

    pub(in crate::inference) fn keyword_fields_from_splat_type(
        ty: &Type,
    ) -> Option<Vec<RecordField>> {
        match ty {
            Type::Record(fields) => fields
                .iter()
                .map(|field| match &field.key {
                    RecordKey::Symbol(_) => Some(field.clone()),
                    RecordKey::String(_) => None,
                })
                .collect(),
            Type::Hash(Some(key), Some(value)) => {
                let names = Self::static_symbol_names_from_type(key)?;
                Some(
                    names
                        .into_iter()
                        .map(|name| RecordField {
                            key: RecordKey::Symbol(name),
                            value: value.as_ref().clone(),
                            optional: false,
                        })
                        .collect(),
                )
            }
            Type::Union(parts) => {
                let mut merged: Vec<RecordField> = Vec::new();
                for (branch_index, part) in parts.iter().enumerate() {
                    let fields = Self::keyword_fields_from_splat_type(part)?;
                    for known in &mut merged {
                        if !fields.iter().any(|field| field.key == known.key) {
                            known.optional = true;
                        }
                    }
                    for field in fields {
                        if let Some(existing) =
                            merged.iter_mut().find(|known| known.key == field.key)
                        {
                            existing.value = existing.value.clone().union_with(field.value);
                            existing.optional |= field.optional;
                        } else {
                            merged.push(RecordField {
                                optional: field.optional || branch_index > 0,
                                ..field
                            });
                        }
                    }
                }
                Some(merged)
            }
            _ => None,
        }
    }

    fn keyword_splat_type_from_expression(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        match node {
            Node::ParenthesesNode { .. } => {
                let body = node.as_parentheses_node()?.body()?;
                self.keyword_splat_type_from_expression(class_name, &body, parse_result, scope)
            }
            Node::StatementsNode { .. } => {
                let statements = node.as_statements_node()?;
                let last = statements.body().iter().last()?;
                self.keyword_splat_type_from_expression(class_name, &last, parse_result, scope)
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node()?;
                let then_type = if let Some(statements) = if_node.statements() {
                    self.keyword_splat_type_from_expression(
                        class_name,
                        &statements.as_node(),
                        parse_result,
                        scope,
                    )?
                } else {
                    Type::Record(Vec::new())
                };
                let else_type = if let Some(subsequent) = if_node.subsequent() {
                    self.keyword_splat_type_from_expression(
                        class_name,
                        &subsequent,
                        parse_result,
                        scope,
                    )?
                } else {
                    Type::Record(Vec::new())
                };
                Some(Type::from_type_vec_preserve_untyped(vec![
                    then_type, else_type,
                ]))
            }
            Node::ElseNode { .. } => {
                let statements = node.as_else_node()?.statements()?;
                self.keyword_splat_type_from_expression(
                    class_name,
                    &statements.as_node(),
                    parse_result,
                    scope,
                )
            }
            Node::NilNode { .. } => Some(Type::Record(Vec::new())),
            Node::HashNode { .. }
                if node
                    .as_hash_node()
                    .is_some_and(|hash| hash.elements().is_empty()) =>
            {
                Some(Type::Record(Vec::new()))
            }
            _ => {
                let ty = self.infer_node_type(class_name, node, parse_result, scope);
                Some(self.resolve_receiver_method_refs(&ty))
            }
        }
    }

    /// The symbol keys that `**node` is known to pass with their own value types, and
    /// whether it may pass other keys too. Keys from an unknown part (such as `args` in
    /// `{ **args, k: v }` or `args.merge(k: v)`) are not listed; a later explicit key is,
    /// because it overrides whatever the unknown part held.
    fn keyword_splat_known_fields(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Vec<RecordField>, bool) {
        let unknown = (Vec::new(), true);
        match node {
            Node::ParenthesesNode { .. } => {
                let Some(body) = node.as_parentheses_node().and_then(|paren| paren.body()) else {
                    return unknown;
                };
                let Some(statements) = body.as_statements_node() else {
                    return self.keyword_splat_known_fields(class_name, &body, parse_result, scope);
                };
                let mut statements = statements.body().iter();
                match (statements.next(), statements.next()) {
                    (Some(only), None) => {
                        self.keyword_splat_known_fields(class_name, &only, parse_result, scope)
                    }
                    _ => unknown,
                }
            }
            Node::HashNode { .. } => {
                let hash = node.as_hash_node().expect("must be HashNode");
                self.keyword_splat_known_fields_from_elements(
                    class_name,
                    hash.elements().iter(),
                    parse_result,
                    scope,
                )
            }
            Node::CallNode { .. } if Self::is_plain_hash_merge_call(node) => {
                // A Hash result shows this is `Hash#merge`, whose later arguments win.
                let merged = self.infer_node_type(class_name, node, parse_result, scope);
                if !Self::type_is_hash_like(&self.resolve_receiver_method_refs(&merged)) {
                    return unknown;
                }
                let call = node.as_call_node().expect("must be CallNode");
                let Some(receiver) = call.receiver() else {
                    return unknown;
                };
                let (mut fields, mut open) =
                    self.keyword_splat_known_fields(class_name, &receiver, parse_result, scope);
                for arg in call
                    .arguments()
                    .iter()
                    .flat_map(|args| args.arguments().iter())
                {
                    let (arg_fields, arg_open) = match arg.as_keyword_hash_node() {
                        Some(hash) => self.keyword_splat_known_fields_from_elements(
                            class_name,
                            hash.elements().iter(),
                            parse_result,
                            scope,
                        ),
                        None => {
                            self.keyword_splat_known_fields(class_name, &arg, parse_result, scope)
                        }
                    };
                    Self::overlay_keyword_splat_fields(
                        &mut fields,
                        &mut open,
                        arg_fields,
                        arg_open,
                    );
                }
                (fields, open)
            }
            Node::NilNode { .. } => (Vec::new(), false),
            _ => {
                let ty = self.infer_node_type(class_name, node, parse_result, scope);
                let ty = self.resolve_receiver_method_refs(&ty);
                match Self::keyword_record_variants_from_type(&ty)
                    .and_then(|_| Self::keyword_fields_from_splat_type(&ty))
                {
                    Some(fields) => (fields, false),
                    None => unknown,
                }
            }
        }
    }

    fn keyword_splat_known_fields_from_elements<'n>(
        &mut self,
        class_name: &str,
        elements: impl Iterator<Item = Node<'n>>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> (Vec<RecordField>, bool) {
        let mut fields = Vec::new();
        let mut open = false;
        for elem in elements {
            let (elem_fields, elem_open) = match &elem {
                Node::AssocNode { .. } => {
                    let assoc = elem.as_assoc_node().expect("must be AssocNode");
                    match Self::record_key_from_node(&assoc.key()) {
                        Some(RecordKey::Symbol(name)) => {
                            let value = self.infer_node_type(
                                class_name,
                                &assoc.value(),
                                parse_result,
                                scope,
                            );
                            let field = RecordField {
                                key: RecordKey::Symbol(name),
                                value,
                                optional: false,
                            };
                            (vec![field], false)
                        }
                        // A string key never matches a keyword parameter.
                        Some(RecordKey::String(_)) => (Vec::new(), false),
                        None => (Vec::new(), true),
                    }
                }
                Node::AssocSplatNode { .. } => {
                    let assoc = elem.as_assoc_splat_node().expect("must be AssocSplatNode");
                    match assoc.value() {
                        Some(value) => {
                            self.keyword_splat_known_fields(class_name, &value, parse_result, scope)
                        }
                        None => (Vec::new(), true),
                    }
                }
                _ => (Vec::new(), true),
            };
            Self::overlay_keyword_splat_fields(&mut fields, &mut open, elem_fields, elem_open);
        }
        (fields, open)
    }

    fn overlay_keyword_splat_fields(
        fields: &mut Vec<RecordField>,
        open: &mut bool,
        additions: Vec<RecordField>,
        additions_open: bool,
    ) {
        if additions_open {
            // The unknown keys may override any key known so far.
            fields.clear();
            *open = true;
        }
        for field in additions {
            match fields.iter_mut().find(|known| known.key == field.key) {
                Some(existing) if field.optional => {
                    existing.value = existing.value.clone().union_with(field.value);
                }
                Some(existing) => *existing = field,
                None => fields.push(field),
            }
        }
    }

    fn is_plain_hash_merge_call(node: &Node<'_>) -> bool {
        node.as_call_node().is_some_and(|call| {
            call.name().as_slice() == b"merge"
                && call.receiver().is_some()
                && call.block().is_none()
                && call.arguments().is_none_or(|args| {
                    args.arguments()
                        .iter()
                        .all(|arg| !matches!(arg, Node::SplatNode { .. }))
                })
        })
    }

    fn call_has_keyword_splat(call_node: &ruby_prism::CallNode<'_>) -> bool {
        call_node.arguments().is_some_and(|args| {
            args.arguments().iter().any(|arg| {
                arg.as_keyword_hash_node().is_some_and(|hash| {
                    hash.elements()
                        .iter()
                        .any(|elem| elem.as_assoc_splat_node().is_some())
                })
            })
        })
    }

    fn static_symbol_names_from_type(ty: &Type) -> Option<Vec<String>> {
        fn collect(ty: &Type, names: &mut Vec<String>) -> bool {
            match ty {
                Type::LiteralSymbol(name) if !name.is_empty() => {
                    names.push((name.clone()).to_string());
                    true
                }
                Type::Union(parts) => parts.iter().all(|part| collect(part, names)),
                _ => false,
            }
        }

        let mut names = Vec::new();
        if !collect(ty, &mut names) || names.is_empty() {
            return None;
        }
        names.sort();
        names.dedup();
        Some(names)
    }

    pub(in crate::inference) fn collect_call_arg_types_scoped(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> (Vec<Type>, HashMap<String, Type>) {
        self.collect_call_arg_types_with_kw(node, parse_result, class_name, scope)
    }

    pub(in crate::inference) fn collect_call_arg_types_scoped_with_rest_shape(
        &mut self,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> CollectedCallArgs {
        let call_node = node.as_call_node().expect("must be CallNode");
        if !Self::call_has_keyword_splat(&call_node) {
            return self.collect_call_args_with_kw_skip(
                &call_node,
                parse_result,
                class_name,
                scope,
                0,
            );
        }
        self.collect_call_arg_types_with_kw_skip_and_shape(
            &call_node,
            parse_result,
            class_name,
            scope,
            0,
            true,
        )
    }

    #[allow(clippy::type_complexity)]
    pub(in crate::inference) fn collect_call_arg_spans(
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
    ) -> (
        Vec<Option<(usize, usize)>>,
        Vec<(String, (usize, usize))>,
        bool,
        bool,
    ) {
        let mut positional_spans: Vec<Option<(usize, usize)>> = Vec::new();
        let mut kw_spans: Vec<(String, (usize, usize))> = Vec::new();
        let mut pos_splat_or_fwd = false;
        let mut kwsplat = false;
        if let Some(args) = call_node.arguments() {
            for arg in args.arguments().iter() {
                match &arg {
                    Node::KeywordHashNode { .. } => {
                        let kw_hash = arg.as_keyword_hash_node().expect("must be KeywordHashNode");
                        let has_non_symbol_key = kw_hash.elements().iter().any(|elem| {
                            elem.as_assoc_node().is_some_and(|assoc| {
                                Self::node_to_symbol_or_label(&assoc.key(), parse_result).is_none()
                            })
                        });
                        if has_non_symbol_key {
                            let loc = arg.location();
                            positional_spans.push(Some((loc.start_offset(), loc.end_offset())));
                        } else {
                            for elem in kw_hash.elements().iter() {
                                match &elem {
                                    Node::AssocNode { .. } => {
                                        let assoc =
                                            elem.as_assoc_node().expect("must be AssocNode");
                                        if let Some(name) = Self::node_to_symbol_or_label(
                                            &assoc.key(),
                                            parse_result,
                                        ) {
                                            let vloc = assoc.value().location();
                                            kw_spans.push((
                                                name,
                                                (vloc.start_offset(), vloc.end_offset()),
                                            ));
                                        }
                                    }
                                    Node::AssocSplatNode { .. } => {
                                        kwsplat = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    Node::SplatNode { .. } => {
                        pos_splat_or_fwd = true;
                        positional_spans.push(None);
                    }
                    Node::ForwardingArgumentsNode { .. } => {
                        pos_splat_or_fwd = true;
                    }
                    _ => {
                        let loc = arg.location();
                        positional_spans.push(Some((loc.start_offset(), loc.end_offset())));
                    }
                }
            }
        }
        (positional_spans, kw_spans, pos_splat_or_fwd, kwsplat)
    }
}
