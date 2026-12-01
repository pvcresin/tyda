//! Inline RBS, Sorbet, and embedded type annotations in comments.

use super::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn rbs_param_annotation_indices(
        param_infos: &[ParamInfo],
        annotations: &[RbsParamAnnotation],
    ) -> Vec<(usize, RbsParamAnnotation)> {
        let mut result = Vec::new();
        for annotation in annotations {
            let Some((index, _)) = param_infos.iter().enumerate().find(|(_, info)| {
                info.name == annotation.name
                    && matches!(info.kind, ParamKind::Block) == annotation.is_block
            }) else {
                continue;
            };
            if result.iter().any(|(existing, _)| *existing == index) {
                continue;
            }
            result.push((index, annotation.clone()));
        }
        result
    }

    pub(in crate::inference) fn record_rbs_param_annotations(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        annotations: &[(usize, RbsParamAnnotation)],
    ) {
        for (index, annotation) in annotations {
            self.set_scoped_annotated_param_type(
                class_name,
                method_name,
                is_singleton,
                *index,
                annotation.ty.clone(),
            );
        }
    }

    pub(in crate::inference) fn rbs_block_meta_from_param_annotations(
        annotations: &[(usize, RbsParamAnnotation)],
    ) -> Option<MethodBlockMeta> {
        annotations
            .iter()
            .find(|(_, annotation)| annotation.is_block)
            .map(|(_, annotation)| MethodBlockMeta {
                yield_param_types: annotation.block_param_types.clone(),
                return_type: annotation.block_return_type.clone(),
                forwarded_block: None,
                yields: true,
                yields_at_least_once: false,
                yield_requires_block: None,
                block_flow: None,
                blockless_return: None,
            })
    }

    pub(in crate::inference) fn apply_rbs_param_annotations_to_scope(
        scope: &mut Scope,
        param_infos: &[ParamInfo],
        annotations: &[(usize, RbsParamAnnotation)],
    ) {
        for (index, annotation) in annotations {
            let Some(param_info) = param_infos.get(*index) else {
                continue;
            };
            if param_info.name.is_empty() {
                continue;
            }
            let ty = match param_info.kind {
                ParamKind::Rest => Type::Array(Some(Box::new(annotation.ty.clone()))),
                ParamKind::DoubleRest => Type::Hash(
                    Some(Box::new(Type::Symbol)),
                    Some(Box::new(annotation.ty.clone())),
                ),
                _ => annotation.ty.clone(),
            };
            scope.set(&param_info.name, ty);
        }
    }

    pub(in crate::inference) fn rbs_inline_return_annotation_for_def_header(
        &self,
        def_start_offset: usize,
        source: &[u8],
        class_name: &str,
    ) -> Option<Type> {
        let line_end = source[def_start_offset..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|pos| def_start_offset + pos)
            .unwrap_or(source.len());
        self.inline_assertion_comments.iter().find_map(|comment| {
            if comment.start_offset <= def_start_offset || comment.start_offset > line_end {
                return None;
            }
            let text =
                std::str::from_utf8(&source[comment.start_offset..comment.end_offset]).ok()?;
            parse_rbs_inline_type_annotation_with_aliases(
                text,
                self.registry.type_aliases(),
                Some(class_name),
            )
        })
    }

    pub(in crate::inference) fn resolve_scoped_annotation_type(
        &mut self,
        class_name: &str,
        ty: &Type,
    ) -> Type {
        if class_name == "Object" || !TypeRegistry::type_contains_scoped_nominal_ref(ty) {
            return ty.clone();
        }
        self.registry
            .resolve_scoped_annotation_type(class_name, ty)
            .0
    }

    pub(in crate::inference) fn set_scoped_annotated_param_type(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        index: usize,
        ty: Type,
    ) {
        let ty = self.resolve_scoped_annotation_type(class_name, &ty);
        self.registry
            .set_annotated_param_type(class_name, method_name, is_singleton, index, ty);
    }

    /// An annotation names types as written, so `Inner` inside `class Outer` may mean
    /// `Outer::Inner`. Resolve the names known now and leave the rest for the merge.
    pub(in crate::inference) fn resolve_scoped_annotated_return_type(
        &mut self,
        class_name: &str,
        method_def: &mut MethodDef,
    ) {
        if class_name == "Object"
            || !TypeRegistry::type_contains_scoped_nominal_ref(&method_def.raw_return_type)
        {
            return;
        }
        let (resolved, any_unresolved) = self
            .registry
            .resolve_scoped_annotation_type(class_name, &method_def.raw_return_type);
        method_def.raw_return_type = resolved;
        if any_unresolved {
            self.registry
                .push_pending_scoped_type_ref(PendingScopedTypeRef {
                    owner_class: class_name.to_string(),
                    method_name: method_def.name.to_string(),
                    is_singleton: method_def.is_singleton,
                    declaration_scope: class_name.to_string(),
                    raw_type: method_def.raw_return_type.clone(),
                });
        }
    }

    pub(in crate::inference) fn extract_sorbet_class_modifiers(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) {
        let modifiers = find_sorbet_modifier_comments(
            comments,
            node.location().start_offset(),
            parse_result.source(),
        );
        if !modifiers.is_empty() {
            self.registry.mark_user_defined(class_name);
            self.registry
                .set_class_modifier_comments(class_name, modifiers.clone());
        }
        for modifier in modifiers {
            if let Some(ancestor) = parse_requires_ancestor_modifier(&modifier) {
                self.registry.add_required_ancestor(class_name, &ancestor);
                self.record_reference(&ancestor);
            }
        }
    }

    pub(in crate::inference) fn extract_class_type_params(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) {
        self.collect_embedded_rbs(class_name, node, parse_result);
        let node_start = node.location().start_offset();
        let source = parse_result.source();
        let line_end = source[node_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|p| node_start + p)
            .unwrap_or(source.len());

        if self.class_comment_index.is_none() {
            let mut index: Vec<(usize, std::string::String)> = parse_result
                .comments()
                .map(|comment| {
                    let text = String::from_utf8_lossy(comment.text()).to_string();
                    let comment_start = comment.location().end_offset() - text.len();
                    (comment_start, text)
                })
                .collect();
            index.sort_unstable_by_key(|(start, _)| *start);
            self.class_comment_index = Some(index);
        }
        let index = self.class_comment_index.take().unwrap_or_default();
        let from = index.partition_point(|(start, _)| *start < node_start);
        for (comment_start, text) in &index[from..] {
            if *comment_start > line_end {
                break;
            }
            if let Some(body) = text.strip_prefix("#:").or_else(|| text.strip_prefix("#")) {
                self.add_class_type_params_from_comment_body(class_name, body.trim());
            }
        }
        self.class_comment_index = Some(index);

        if let Some(lines) = find_method_annotations(comments, node_start, source) {
            for line in lines {
                if let Some(body) = line.strip_prefix("#:") {
                    self.add_class_type_params_from_comment_body(class_name, body.trim());
                } else if let Some(decl) = line
                    .strip_prefix("# @rbs generic")
                    .filter(|rest| rest.starts_with(char::is_whitespace))
                {
                    self.add_class_type_param_decls(class_name, decl.trim());
                }
            }
        }
    }

    /// Reads `# @rbs!` blocks directly in this class body: the indented comment lines after the
    /// marker are RBS declarations, loaded for inference and rendered as written.
    fn collect_embedded_rbs(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        let (keyword, body) = if let Some(class_node) = node.as_class_node() {
            ("class", class_node.body())
        } else if let Some(module_node) = node.as_module_node() {
            ("module", module_node.body())
        } else {
            return;
        };
        let Some(statements) = body.and_then(|body| body.as_statements_node()) else {
            return;
        };
        let (start, end) = (node.location().start_offset(), node.location().end_offset());
        let nested: Vec<(usize, usize)> = statements
            .body()
            .iter()
            .filter(|child| {
                matches!(
                    child,
                    Node::ClassNode { .. }
                        | Node::ModuleNode { .. }
                        | Node::SingletonClassNode { .. }
                )
            })
            .map(|child| {
                (
                    child.location().start_offset(),
                    child.location().end_offset(),
                )
            })
            .collect();
        let source = parse_result.source();
        let mut blocks: Vec<Vec<String>> = Vec::new();
        let mut current: Option<(Vec<String>, usize)> = None;
        for comment in parse_result.comments() {
            let location = comment.location();
            let (comment_start, comment_end) = (location.start_offset(), location.end_offset());
            if comment_start < start
                || comment_end > end
                || nested
                    .iter()
                    .any(|(from, to)| comment_start >= *from && comment_end <= *to)
            {
                continue;
            }
            let text = String::from_utf8_lossy(location.as_slice()).to_string();
            let follows = current.as_ref().is_some_and(|(_, previous_end)| {
                source[*previous_end..comment_start]
                    .iter()
                    .filter(|byte| **byte == b'\n')
                    .count()
                    == 1
                    && source[*previous_end..comment_start]
                        .iter()
                        .all(|byte| byte.is_ascii_whitespace())
            });
            // `# @rbs!` blocks continue with indented lines, `#: type` aliases with `#|` lines.
            let continuation = current.as_ref().and_then(|(lines, _)| {
                let prefix = if lines.first().is_some_and(|line| line.starts_with("type ")) {
                    "#|"
                } else {
                    "#  "
                };
                text.strip_prefix(prefix)
            });
            if follows && let Some(rest) = continuation {
                if let Some((lines, previous_end)) = current.as_mut() {
                    if lines.first().is_some_and(|line| line.starts_with("type ")) {
                        let rest = rest.trim();
                        if !lines[0].ends_with('(') && !rest.starts_with(')') {
                            lines[0].push(' ');
                        }
                        lines[0].push_str(rest);
                    } else {
                        lines.push(text[1..].to_string());
                    }
                    *previous_end = comment_end;
                }
                continue;
            }
            if let Some((lines, _)) = current.take()
                && !lines.is_empty()
            {
                blocks.push(lines);
            }
            if text.trim_end() == "# @rbs!" {
                current = Some((Vec::new(), comment_end));
            } else if let Some(alias) = Self::inline_type_alias_head(&text) {
                current = Some((vec![alias.to_string()], comment_end));
            }
        }
        if let Some((lines, _)) = current
            && !lines.is_empty()
        {
            blocks.push(lines);
        }
        for lines in blocks {
            let indent = lines
                .iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| line.len() - line.trim_start().len())
                .min()
                .unwrap_or(0);
            let text = lines
                .iter()
                .map(|line| line.get(indent..).unwrap_or("").trim_end())
                .collect::<Vec<_>>()
                .join("\n");
            let mut embedded = TypeRegistry::new();
            crate::rbs::import::load_rbs_string(
                &format!("{keyword} {class_name}\n{text}\nend\n"),
                &mut embedded,
            );
            embedded.mark_all_methods_as_external_source();
            self.registry.merge_rbs_registry(&embedded);
            self.registry.add_embedded_rbs(class_name, text);
        }
    }

    /// `type name = ...` from `# @rbs type name = ...` or `#: type name = ...`.
    fn inline_type_alias_head(comment: &str) -> Option<&str> {
        let body = comment.strip_prefix('#')?;
        let body = body
            .strip_prefix(':')
            .or_else(|| body.trim_start().strip_prefix("@rbs"))?
            .trim();
        body.starts_with("type ").then_some(body)
    }

    fn add_class_type_params_from_comment_body(&mut self, class_name: &str, body: &str) {
        let Some(inner) = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) else {
            return;
        };
        if self.add_class_type_param_decls(class_name, inner) {
            return;
        }
        for param in Self::split_type_args(inner) {
            let param = param.trim();
            if param.is_empty() {
                continue;
            }
            let param = param
                .strip_prefix("out ")
                .or_else(|| param.strip_prefix("in "))
                .unwrap_or(param)
                .trim();
            let Some(name) = param
                .split(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '<' | '>' | '='))
                .find(|part| !part.is_empty())
            else {
                continue;
            };
            self.registry
                .add_class_type_param(class_name, name.to_string());
        }
    }

    /// Reads `out T < Bound, U` with the RBS parser; false when it is not valid RBS.
    fn add_class_type_param_decls(&mut self, class_name: &str, params: &str) -> bool {
        let Ok(signature) = rbs_sys::parse_signature(&format!("class TypeParams[{params}]\nend\n"))
        else {
            return false;
        };
        let Some(rbs_sys::Declaration::Class {
            type_params,
            type_param_bounds,
            type_param_modifiers,
            ..
        }) = signature.declarations.into_iter().next()
        else {
            return false;
        };
        for name in type_params {
            self.registry.add_class_type_param(class_name, name);
        }
        for (name, modifiers) in type_param_modifiers {
            self.registry
                .set_class_type_param_modifiers(class_name, &name, modifiers);
        }
        for (name, bound) in type_param_bounds {
            self.registry.add_class_type_param_bound(
                class_name,
                &name,
                crate::rbs::ir::RbsType::from(&bound),
            );
        }
        true
    }

    pub(in crate::inference) fn inline_assertion_for_node<'b>(
        &'b self,
        node: &Node<'_>,
        parse_result: &[u8],
    ) -> Option<&'b InlineAssertion> {
        find_inline_assertion_for_node(
            &self.inline_assertion_comments,
            parse_result,
            node.location().start_offset(),
            node.location().end_offset(),
        )
    }

    fn apply_inline_assertion_to_type(
        &self,
        asserted_type: Type,
        assertion: &InlineAssertion,
    ) -> Type {
        match assertion {
            InlineAssertion::Explicit(ty) => ty.clone(),
            InlineAssertion::NonNil => Self::remove_nil(&asserted_type),
        }
    }

    pub(in crate::inference) fn apply_inline_assertion_for_node(
        &self,
        node: &Node<'_>,
        source: &[u8],
        inferred_type: Type,
    ) -> Type {
        self.inline_assertion_for_node(node, source)
            .map(|assertion| self.apply_inline_assertion_to_type(inferred_type.clone(), assertion))
            .unwrap_or(inferred_type)
    }

    pub(in crate::inference) fn apply_sorbet_self_bind_for_statement(
        &self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        let Some(raw_type) = find_sorbet_self_bind_for_statement(
            &self.self_bind_comments,
            node.location().start_offset(),
            parse_result.source(),
        ) else {
            return;
        };
        let Ok(rbs_type) = rbs_sys::parse_type(raw_type) else {
            return;
        };
        let ty = convert_imported_rbs_type(
            &rbs_ir::RbsType::from(&rbs_type),
            self.registry.type_aliases(),
            Some(class_name),
        );
        scope.self_override = Some(ty);
    }
}
