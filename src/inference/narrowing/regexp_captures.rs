//! Locals and captures bound by regexp matches.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn bind_match_write_captures(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &mut Scope,
    ) {
        if let Node::MatchWriteNode { .. } = predicate {
            let match_node = predicate
                .as_match_write_node()
                .expect("must be MatchWriteNode");
            scope.regexp_match_captures = true;
            scope.regexp_required_captures = 0;
            for target in match_node.targets().iter() {
                self.assign_multi_target(class_name, &target, Type::String, parse_result, scope);
            }
        }
    }

    /// A truthy `=~` or `match` against a regexp literal leaves the match in `$~`. Returns the
    /// mask of capture groups that hold a String after it.
    pub(in crate::inference) fn truthy_predicate_regexp_captures(
        predicate: &Node<'_>,
    ) -> Option<u64> {
        let regexp_captures = |node: &Node<'_>| match node {
            Node::RegularExpressionNode { .. } => {
                let regexp = node.as_regular_expression_node()?;
                Some(if regexp.is_extended() {
                    0
                } else {
                    Self::required_regexp_captures(regexp.unescaped())
                })
            }
            _ => None,
        };
        match predicate {
            Node::CallNode { .. } => {
                let call = predicate.as_call_node().expect("must be CallNode");
                // A truthy `sub!` / `gsub!` means its pattern matched.
                if matches!(call.name().as_slice(), b"sub!" | b"gsub!") {
                    return call
                        .arguments()
                        .and_then(|args| args.arguments().iter().next())
                        .and_then(|arg| regexp_captures(&arg));
                }
                if !matches!(call.name().as_slice(), b"=~" | b"match") {
                    return None;
                }
                call.receiver()
                    .and_then(|receiver| regexp_captures(&receiver))
                    .or_else(|| {
                        call.arguments()
                            .and_then(|args| args.arguments().iter().next())
                            .and_then(|arg| regexp_captures(&arg))
                    })
            }
            // The right side runs last, so its match is the one left in `$~`.
            Node::AndNode { .. } => {
                let and_node = predicate.as_and_node().expect("must be AndNode");
                Self::truthy_predicate_regexp_captures(&and_node.right())
                    .or_else(|| Self::truthy_predicate_regexp_captures(&and_node.left()))
            }
            Node::ParenthesesNode { .. } => predicate
                .as_parentheses_node()
                .and_then(|parens| parens.body())
                .and_then(|body| body.as_statements_node())
                .and_then(|statements| statements.body().iter().last())
                .and_then(|last| Self::truthy_predicate_regexp_captures(&last)),
            _ => None,
        }
    }

    pub(in crate::inference) fn predicate_matches_interpolated_regexp(
        predicate: &Node<'_>,
    ) -> bool {
        let Some(call) = predicate.as_call_node() else {
            return false;
        };
        matches!(
            call.name().as_slice(),
            b"=~" | b"match" | b"sub!" | b"gsub!"
        ) && (call
            .receiver()
            .is_some_and(|receiver| receiver.as_interpolated_regular_expression_node().is_some())
            || call
                .arguments()
                .and_then(|args| args.arguments().iter().next())
                .is_some_and(|arg| arg.as_interpolated_regular_expression_node().is_some()))
    }

    /// Inside the block of `gsub` / `scan` style calls, `$~` is the match of their own pattern.
    pub(in crate::inference) fn record_regexp_block_captures(
        &mut self,
        call: &ruby_prism::CallNode<'_>,
    ) {
        if !matches!(
            call.name().as_slice(),
            b"gsub" | b"gsub!" | b"sub" | b"sub!" | b"scan"
        ) {
            return;
        }
        let Some(block) = call.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let Some(pattern) = call
            .arguments()
            .and_then(|args| args.arguments().iter().next())
        else {
            return;
        };
        let mask = if let Some(regexp) = pattern.as_regular_expression_node() {
            Some(if regexp.is_extended() {
                0
            } else {
                Self::required_regexp_captures(regexp.unescaped())
            })
        } else if pattern.as_interpolated_regular_expression_node().is_some() {
            None
        } else {
            return;
        };
        let range = (
            block.location().start_offset(),
            block.location().end_offset(),
            mask,
        );
        if !self.regexp_block_captures.contains(&range) {
            self.regexp_block_captures.push(range);
        }
    }

    /// Capture groups of a regexp source that take part in every match: not under `?`, `*`,
    /// `{0,...}`, an alternation or a lookaround. Named groups or anything unusual give 0.
    fn required_regexp_captures(source: &[u8]) -> u64 {
        struct Frame {
            parent: usize,
            optional: bool,
            alternation: bool,
        }
        let mut frames = vec![Frame {
            parent: 0,
            optional: false,
            alternation: false,
        }];
        let mut open = vec![0usize];
        let mut captures: Vec<usize> = Vec::new();
        let mut i = 0;
        while i < source.len() {
            match source[i] {
                b'\\' => i += 1,
                b'[' => {
                    let mut depth = 1;
                    i += 1;
                    while i < source.len() && depth > 0 {
                        match source[i] {
                            b'\\' => i += 1,
                            b'[' => depth += 1,
                            b']' => depth -= 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    continue;
                }
                b'(' => {
                    let rest = &source[i + 1..];
                    let capturing = !rest.starts_with(b"?");
                    if rest.starts_with(b"?<")
                        && !rest.starts_with(b"?<=")
                        && !rest.starts_with(b"?<!")
                        || rest.starts_with(b"?'")
                    {
                        return 0;
                    }
                    let lookaround = rest.starts_with(b"?=")
                        || rest.starts_with(b"?!")
                        || rest.starts_with(b"?<=")
                        || rest.starts_with(b"?<!");
                    frames.push(Frame {
                        parent: *open.last().expect("root frame"),
                        optional: lookaround,
                        alternation: false,
                    });
                    let id = frames.len() - 1;
                    if capturing {
                        captures.push(id);
                    }
                    open.push(id);
                }
                b')' => {
                    if open.len() == 1 {
                        return 0;
                    }
                    let id = open.pop().expect("open frame");
                    let quantifier = source.get(i + 1..).unwrap_or_default();
                    if quantifier.starts_with(b"?")
                        || quantifier.starts_with(b"*")
                        || quantifier.starts_with(b"{0")
                        || quantifier.starts_with(b"{,")
                    {
                        frames[id].optional = true;
                    }
                }
                b'|' => frames[*open.last().expect("open frame")].alternation = true,
                _ => {}
            }
            i += 1;
        }
        if open.len() != 1 {
            return 0;
        }
        let mut mask = 0u64;
        for (index, &frame) in captures.iter().enumerate().take(64) {
            let mut required = !frames[frame].optional;
            let mut current = frame;
            while required && current != 0 {
                current = frames[current].parent;
                required = !frames[current].optional && !frames[current].alternation;
            }
            if required {
                mask |= 1 << index;
            }
        }
        mask
    }

    /// Loads the classes a nested capture compares, so binding can check their superclasses.
    pub(in crate::inference) fn load_nested_capture_classes(
        &mut self,
        pattern: &Node<'_>,
        subject_type: Option<&Type>,
    ) {
        struct CaptureClasses(Vec<String>);
        impl<'pr> ruby_prism::Visit<'pr> for CaptureClasses {
            fn visit_capture_pattern_node(&mut self, node: &ruby_prism::CapturePatternNode<'pr>) {
                let value = node.value();
                if matches!(
                    value,
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                ) {
                    let name = String::from_utf8_lossy(value.location().as_slice());
                    self.0.push(name.trim_start_matches("::").to_string());
                }
                ruby_prism::visit_capture_pattern_node(self, node);
            }
        }
        let mut targets = CaptureClasses(Vec::new());
        ruby_prism::Visit::visit(&mut targets, pattern);
        if targets.0.is_empty() {
            return;
        }
        let mut names = targets.0;
        if let Some(subject_type) = subject_type {
            let mut pending = vec![subject_type];
            while let Some(ty) = pending.pop() {
                match ty {
                    Type::Union(parts) | Type::Tuple(parts) => pending.extend(parts),
                    Type::Array(Some(inner)) => pending.push(inner),
                    Type::Hash(key, value) => pending.extend(key.iter().chain(value).map(|t| &**t)),
                    other => names.extend(self.type_to_class_name(other)),
                }
            }
        }
        for name in names {
            self.ensure_class_available(&name);
        }
    }
}
