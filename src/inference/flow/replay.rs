//! Replaying method bodies once more is known (deferred and backward passes).

use crate::inference::*;

#[derive(Debug, Clone, Copy, Default)]
struct DeferredMethodReplay {
    is_singleton: bool,
    receiver_dependency_resolved: bool,
    case_dispatch_needs_replay: bool,
    source_return_dependency_resolved: bool,
    /// A method this body passes its own block to now returns that block's value.
    block_forward_resolved: bool,
    /// The replay only reads other files' classes: parameters stay unbound, since the calls
    /// it types do not depend on them.
    reads_references_only: bool,
    /// The replay keeps what the body gives to other methods and ivars.
    records_facts: bool,
}

impl<'a> InferenceEngine<'a> {
    pub(crate) fn load_workspace_classes_in_replay(&mut self) {
        self.replay_loads_workspace_classes = true;
    }

    /// Only the replay walk loads them, once this file's own declarations are collected.
    pub(in crate::inference) fn ensure_replay_workspace_class(&mut self, class_name: &str) {
        if !self.replay_loads_workspace_classes
            || !self.replaying_method_body
            || self.replay_workspace_classes.contains(class_name)
        {
            return;
        }
        self.replay_workspace_classes.insert(class_name.to_string());
        let Some((_, workspace)) = self.replay_bodies else {
            return;
        };
        if self.registry.file_contribution_names().contains(class_name)
            || self
                .registry
                .class_data_for(class_name)
                .is_some_and(ClassData::has_type_substance)
        {
            return;
        }
        if workspace
            .class_data_for(class_name)
            .is_some_and(ClassData::has_type_substance)
        {
            self.registry.merge_rbs_class_from(workspace, class_name);
            self.registry
                .copy_class_block_meta_from(workspace, class_name);
            self.class_loads += 1;
        }
    }

    pub(crate) fn limit_bodies_to_replay(
        &mut self,
        offsets: HashSet<usize>,
        workspace: &'a TypeRegistry,
        grades_sites: bool,
    ) {
        self.replay_bodies = Some((offsets, workspace));
        self.grades_replayed_sites = grades_sites;
    }

    /// The return a CLI replay uses for a method body in its first walk. A body it does not
    /// replay would be typed with less than the merged registry knows, so it reads that
    /// return.
    pub(in crate::inference) fn replay_skipped_body_return(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_offset: usize,
    ) -> Option<Type> {
        let (offsets, workspace) = self.replay_bodies.as_ref()?;
        // A replayed body is typed once, by the replay with the callers' types.
        if offsets.contains(&def_offset) {
            return Some(Type::Untyped);
        }
        Some(
            workspace
                .lookup_method_def(class_name, method_name, is_singleton)
                .map(|method| method.raw_return_type.clone())
                .unwrap_or(Type::Untyped),
        )
    }

    /// Types the requested bodies again with the given argument types, which come from every
    /// caller in the workspace, and returns their new raw returns.
    /// The block contract a CLI replay uses for a method body it does not replay. Its walk
    /// skips that body, so it reads what the merged registry holds.
    pub(in crate::inference) fn replay_skipped_body_block_meta(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        def_offset: usize,
    ) -> Option<MethodBlockMeta> {
        let (offsets, workspace) = self.replay_bodies.as_ref()?;
        if offsets.contains(&def_offset) {
            return None;
        }
        workspace
            .lookup_method_block_meta(class_name, method_name, is_singleton)
            .cloned()
    }

    pub(crate) fn replay_param_dependent_bodies<'b>(
        &mut self,
        program: &ruby_prism::ProgramNode<'b>,
        parse_result: &ParseResult<'b>,
        requests: &[ParamReplayRequest],
    ) -> Vec<ParamReplayResult> {
        let mut offsets = HashMap::with_capacity(requests.len());
        for request in requests {
            let body = &request.body;
            // A replay for references alone keeps the callers the first pass saw.
            if request.positional.is_empty() && request.keywords.is_empty() {
                offsets.insert(
                    body.def_offset,
                    DeferredMethodReplay {
                        is_singleton: body.is_singleton,
                        reads_references_only: true,
                        records_facts: request.records_block_value_facts,
                        ..DeferredMethodReplay::default()
                    },
                );
                continue;
            }
            self.registry.replace_method_call_sites(
                body.owner.as_str(),
                CallSite {
                    method_name: body.method.as_str().into(),
                    method_is_singleton: body.is_singleton,
                    arg_types: request.positional.clone(),
                    keyword_arg_types: request.keywords.iter().cloned().collect(),
                    keyword_rest_shape: None,
                    block: None,
                    caller_context: None,
                    open_splat: None,
                    self_call: false,
                },
            );
            offsets.insert(
                body.def_offset,
                DeferredMethodReplay {
                    is_singleton: body.is_singleton,
                    receiver_dependency_resolved: false,
                    case_dispatch_needs_replay: false,
                    source_return_dependency_resolved: false,
                    block_forward_resolved: false,
                    reads_references_only: false,
                    records_facts: request.records_block_value_facts,
                },
            );
        }
        self.suppress_external_merge = true;
        let mut changed_method_returns = FxHashSet::default();
        self.backward_propagate_in_statements(
            "Object",
            &program.statements(),
            parse_result,
            &offsets,
            false,
            &mut changed_method_returns,
        );
        self.suppress_external_merge = false;
        requests
            .iter()
            .filter_map(|request| {
                let body = &request.body;
                let method = self.registry.lookup_method_def(
                    body.owner.as_str(),
                    body.method.as_str(),
                    body.is_singleton,
                )?;
                let block_value_facts = self
                    .replayed_body_facts
                    .remove(&body.def_offset)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|fact| {
                        body.block_value_facts
                            .iter()
                            .any(|first_pass| first_pass.is_same_site(fact))
                    })
                    .collect();
                Some(ParamReplayResult {
                    body: body.clone(),
                    block_value_facts,
                    reference_sites: self
                        .replayed_body_sites
                        .remove(&body.def_offset)
                        .unwrap_or_default(),
                    return_type: method.raw_return_type.clone(),
                    block_meta: self
                        .registry
                        .lookup_method_block_meta(
                            body.owner.as_str(),
                            body.method.as_str(),
                            body.is_singleton,
                        )
                        .cloned(),
                })
            })
            .collect()
    }

    pub fn backward_propagate<'b>(
        &mut self,
        program: &ruby_prism::ProgramNode<'b>,
        parse_result: &ParseResult<'b>,
    ) {
        self.replay_deferred_method_bodies(program, parse_result, true);
        // A body that was never replayed still made these calls; its callers' context resolves them.
        for (owner, site) in std::mem::take(&mut self.suppressed_body_call_sites)
            .into_values()
            .flatten()
        {
            self.registry.add_call_site(&owner, site);
        }
    }

    pub(crate) fn replay_deferred_block_receiver_bodies<'b>(
        &mut self,
        program: &ruby_prism::ProgramNode<'b>,
        parse_result: &ParseResult<'b>,
    ) {
        self.replay_deferred_method_bodies(program, parse_result, false);
    }

    fn replay_deferred_method_bodies<'b>(
        &mut self,
        program: &ruby_prism::ProgramNode<'b>,
        parse_result: &ParseResult<'b>,
        include_existing_defer_reasons: bool,
    ) {
        if self.deferred_method_bodies.is_empty() {
            return;
        }
        let mut deferred_receiver_visiting = FxHashSet::default();
        let deferred_offsets: HashMap<usize, DeferredMethodReplay> =
            std::mem::take(&mut self.deferred_method_bodies)
                .into_iter()
                .filter_map(|body| {
                    // Replay only when such a method turned out to return its block's value.
                    let block_forward_resolved = body.late_block_forwards.iter().any(
                        |(owner, method_name, is_singleton)| {
                            self.registry
                                .lookup_method_def(owner, method_name, *is_singleton)
                                .is_some_and(|method| {
                                    Self::type_contains_block_return_ref(&method.raw_return_type)
                                })
                        },
                    );
                    let receiver_dependency_resolved = body.has_super_call
                        || body
                            .unresolved_block_receivers
                            .as_ref()
                            .is_some_and(|receivers| {
                                receivers.iter().any(|receiver| {
                                    Self::deferred_receiver_type_resolves_to_concrete(
                                        &self.registry,
                                        &body.class_name,
                                        receiver,
                                        &mut deferred_receiver_visiting,
                                    )
                                })
                            });
                    if include_existing_defer_reasons {
                        if !body.has_existing_defer_reason
                            && !receiver_dependency_resolved
                            && !block_forward_resolved
                        {
                            return None;
                        }
                    } else if !receiver_dependency_resolved && !block_forward_resolved {
                        return None;
                    }
                    Some((
                        body.start_offset,
                        DeferredMethodReplay {
                            is_singleton: body.is_singleton,
                            receiver_dependency_resolved,
                            case_dispatch_needs_replay: include_existing_defer_reasons
                                && body.has_case_class_dispatch,
                            source_return_dependency_resolved: block_forward_resolved,
                            block_forward_resolved,
                            reads_references_only: false,
                            records_facts: false,
                        },
                    ))
                })
                .collect();
        if deferred_offsets.is_empty() {
            return;
        }
        drop(deferred_receiver_visiting);
        let statements = program.statements();
        self.suppress_external_merge = true;
        let mut changed_method_returns = FxHashSet::default();
        self.backward_propagate_in_statements(
            "Object",
            &statements,
            parse_result,
            &deferred_offsets,
            false,
            &mut changed_method_returns,
        );
        if include_existing_defer_reasons {
            // Super / helper call sites recorded in the first walk need a second
            // pass so callees see the newly concrete argument types.
            self.backward_propagate_in_statements(
                "Object",
                &statements,
                parse_result,
                &deferred_offsets,
                false,
                &mut changed_method_returns,
            );

            if !changed_method_returns.is_empty() {
                let stable_changed_methods =
                    self.stable_direct_source_callees(&changed_method_returns);
                let mut caller_offsets = HashMap::new();
                self.replayed_callee_names = changed_method_returns
                    .iter()
                    .map(|(_, name, _)| name.clone())
                    .collect();
                {
                    self.collect_direct_source_callers_in_statements(
                        "Object",
                        &statements,
                        parse_result,
                        false,
                        &stable_changed_methods,
                        &mut caller_offsets,
                    );
                }
                if !caller_offsets.is_empty() {
                    let mut ignored_changed_returns = FxHashSet::default();
                    self.backward_propagate_in_statements(
                        "Object",
                        &statements,
                        parse_result,
                        &caller_offsets,
                        false,
                        &mut ignored_changed_returns,
                    );
                }
            }
        }
        self.suppress_external_merge = false;
    }

    fn backward_propagate_in_statements<'b>(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'b>,
        parse_result: &ParseResult<'b>,
        deferred_offsets: &HashMap<usize, DeferredMethodReplay>,
        in_singleton_class: bool,
        changed_method_returns: &mut FxHashSet<(String, String, bool)>,
    ) {
        for node in statements.body().iter() {
            match &node {
                Node::CallNode { .. } => {
                    if let Some(replay) = deferred_offsets.get(&node.location().start_offset())
                        && let Some(call_node) = node.as_call_node()
                    {
                        self.reinfer_define_method_block(
                            class_name,
                            &call_node,
                            parse_result,
                            replay.is_singleton || in_singleton_class,
                        );
                    }
                }
                Node::ClassNode { .. } => {
                    let class_node = node.as_class_node().expect("must be ClassNode");
                    let name_node = class_node.constant_path();
                    let class_name_str =
                        self.resolve_nested_definition_name(class_name, &name_node, parse_result);
                    if let Some(body_node) = class_node.body()
                        && let Some(body_stmts) = body_node.as_statements_node()
                    {
                        self.backward_propagate_in_statements(
                            &class_name_str,
                            &body_stmts,
                            parse_result,
                            deferred_offsets,
                            false,
                            changed_method_returns,
                        );
                    }
                }
                Node::ModuleNode { .. } => {
                    let module_node = node.as_module_node().expect("must be ModuleNode");
                    let name_node = module_node.constant_path();
                    let module_name_str =
                        self.resolve_nested_definition_name(class_name, &name_node, parse_result);
                    if let Some(body_node) = module_node.body()
                        && let Some(body_stmts) = body_node.as_statements_node()
                    {
                        self.backward_propagate_in_statements(
                            &module_name_str,
                            &body_stmts,
                            parse_result,
                            deferred_offsets,
                            false,
                            changed_method_returns,
                        );
                    }
                }
                Node::SingletonClassNode { .. } => {
                    let sc_node = node
                        .as_singleton_class_node()
                        .expect("must be SingletonClassNode");
                    let owner = self.resolve_singleton_class_owner(
                        class_name,
                        &sc_node.expression(),
                        parse_result,
                    );
                    if let Some(owner) = owner
                        && let Some(body) = sc_node.body()
                        && let Some(body_stmts) = body.as_statements_node()
                    {
                        self.backward_propagate_in_statements(
                            &owner,
                            &body_stmts,
                            parse_result,
                            deferred_offsets,
                            true,
                            changed_method_returns,
                        );
                    }
                }
                Node::DefNode { .. } => {
                    let def_node = node.as_def_node().expect("must be DefNode");
                    let start_offset = def_node.location().start_offset();
                    if let Some(replay) = deferred_offsets.get(&start_offset).copied() {
                        let is_singleton = replay.is_singleton;
                        let (method_owner, _) = self.const_receiver_method_owner(
                            class_name,
                            &def_node,
                            parse_result,
                            in_singleton_class,
                        );
                        let previous_case_when_narrowing = std::mem::replace(
                            &mut self.case_when_narrowing_enabled,
                            replay.case_dispatch_needs_replay,
                        );
                        let previous_return_type = self
                            .registry
                            .lookup_method_def(
                                &method_owner,
                                &String::from_utf8_lossy(def_node.name().as_slice()),
                                is_singleton || in_singleton_class,
                            )
                            .map(|method| method.raw_return_type.clone());
                        let method_name =
                            String::from_utf8_lossy(def_node.name().as_slice()).to_string();
                        let previous_read_settled_ivars = std::mem::replace(
                            &mut self.read_settled_ivars,
                            replay.receiver_dependency_resolved,
                        );
                        self.reinfer_method_body(
                            &method_owner,
                            &def_node,
                            parse_result,
                            DeferredMethodReplay {
                                is_singleton: is_singleton || in_singleton_class,
                                ..replay
                            },
                        );
                        self.read_settled_ivars = previous_read_settled_ivars;
                        self.case_when_narrowing_enabled = previous_case_when_narrowing;
                        let updated_return_type = self
                            .registry
                            .lookup_method_def(
                                &method_owner,
                                &method_name,
                                is_singleton || in_singleton_class,
                            )
                            .map(|method| method.raw_return_type.clone());
                        if (previous_return_type != updated_return_type
                            || replay.receiver_dependency_resolved)
                            && updated_return_type.is_some()
                        {
                            changed_method_returns.insert((
                                method_owner,
                                method_name,
                                is_singleton || in_singleton_class,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn direct_call_node<'b>(body: &Node<'b>) -> Option<ruby_prism::CallNode<'b>> {
        match body {
            Node::CallNode { .. } => body.as_call_node(),
            Node::StatementsNode { .. } => {
                let mut statements = body.as_statements_node()?.body().iter();
                let statement = statements.next()?;
                if statements.next().is_some() {
                    return None;
                }
                statement.as_call_node()
            }
            _ => None,
        }
    }

    /// Bare calls have a dependency on the method they name; a call through a receiver is matched by
    /// name in the body, which keeps its replay cheap.
    fn body_calls_with_receiver(body: &Node<'_>) -> bool {
        Self::direct_call_node(body).is_none_or(|call| call.receiver().is_some())
    }

    fn direct_implicit_call_name(body: &Node<'_>) -> Option<String> {
        let call = Self::direct_call_node(body)?;
        (call.receiver().is_none() && call.block().is_none())
            .then(|| String::from_utf8_lossy(call.name().as_slice()).to_string())
    }

    fn call_site_types_are_stable(site: &CallSite) -> bool {
        !site
            .arg_types
            .iter()
            .any(Self::type_needs_backward_propagation)
            && !site
                .keyword_arg_types
                .values()
                .any(Self::type_needs_backward_propagation)
            && !site
                .keyword_rest_shape
                .as_deref()
                .is_some_and(Self::type_needs_backward_propagation)
            && !site.block.as_deref().is_some_and(|block| {
                let pending =
                    |ty: &Type| *ty != Type::Untyped && Self::type_needs_backward_propagation(ty);
                block.params.iter().any(|param| pending(&param.param_type))
                    || pending(&block.return_type)
            })
    }

    fn stable_direct_source_callees(
        &self,
        changed_methods: &FxHashSet<(String, String, bool)>,
    ) -> FxHashSet<(String, String, bool)> {
        let mut candidates = FxHashSet::default();
        for (owner, method_name, is_singleton) in changed_methods {
            if self.registry.method_call_has_user_source_definition(
                owner,
                method_name,
                *is_singleton,
            ) {
                candidates.insert((owner.clone(), method_name.clone(), *is_singleton));
            }
        }
        if candidates.is_empty() {
            return candidates;
        }

        let candidate_owners: FxHashSet<String> = candidates
            .iter()
            .map(|(owner, _, _)| owner.clone())
            .collect();
        let mut stability = HashMap::new();
        for owner in candidate_owners {
            for site in self.registry.get_call_sites(&owner) {
                let key = (
                    owner.clone(),
                    site.method_name.to_string(),
                    site.method_is_singleton,
                );
                if candidates.contains(&key) {
                    let stable = Self::call_site_types_are_stable(site);
                    stability
                        .entry(key)
                        .and_modify(|previous| *previous &= stable)
                        .or_insert(stable);
                }
            }
        }
        candidates.retain(|key| stability.get(key) != Some(&false));
        candidates
    }

    fn collect_direct_source_callers_in_statements<'b>(
        &mut self,
        class_name: &str,
        statements: &ruby_prism::StatementsNode<'b>,
        parse_result: &ParseResult<'b>,
        in_singleton_class: bool,
        changed_callees: &FxHashSet<(String, String, bool)>,
        callers: &mut HashMap<usize, DeferredMethodReplay>,
    ) {
        for node in statements.body().iter() {
            match node {
                Node::ClassNode { .. } => {
                    let class_node = node.as_class_node().expect("must be ClassNode");
                    let name_node = class_node.constant_path();
                    let nested_name =
                        self.resolve_nested_definition_name(class_name, &name_node, parse_result);
                    if let Some(body) = class_node.body().and_then(|body| body.as_statements_node())
                    {
                        self.collect_direct_source_callers_in_statements(
                            &nested_name,
                            &body,
                            parse_result,
                            false,
                            changed_callees,
                            callers,
                        );
                    }
                }
                Node::ModuleNode { .. } => {
                    let module_node = node.as_module_node().expect("must be ModuleNode");
                    let name_node = module_node.constant_path();
                    let nested_name =
                        self.resolve_nested_definition_name(class_name, &name_node, parse_result);
                    if let Some(body) = module_node
                        .body()
                        .and_then(|body| body.as_statements_node())
                    {
                        self.collect_direct_source_callers_in_statements(
                            &nested_name,
                            &body,
                            parse_result,
                            false,
                            changed_callees,
                            callers,
                        );
                    }
                }
                Node::SingletonClassNode { .. } => {
                    let singleton_class = node
                        .as_singleton_class_node()
                        .expect("must be SingletonClassNode");
                    let owner = self.resolve_singleton_class_owner(
                        class_name,
                        &singleton_class.expression(),
                        parse_result,
                    );
                    if let Some(owner) = owner
                        && let Some(body) = singleton_class
                            .body()
                            .and_then(|body| body.as_statements_node())
                    {
                        self.collect_direct_source_callers_in_statements(
                            &owner,
                            &body,
                            parse_result,
                            true,
                            changed_callees,
                            callers,
                        );
                    }
                }
                Node::DefNode { .. } => {
                    let def_node = node.as_def_node().expect("must be DefNode");
                    let Some(body) = def_node.body() else {
                        continue;
                    };
                    let method_is_singleton = in_singleton_class || def_node.receiver().is_some();
                    let (caller_owner, _) = self.const_receiver_method_owner(
                        class_name,
                        &def_node,
                        parse_result,
                        in_singleton_class,
                    );
                    let caller_name = String::from_utf8_lossy(def_node.name().as_slice());
                    let caller_return_is_unknown = self
                        .registry
                        .lookup_method_def(&caller_owner, &caller_name, method_is_singleton)
                        .is_some_and(|method| Self::type_contains_untyped(&method.raw_return_type));
                    if caller_return_is_unknown
                        && self.replayed_callee_names.iter().any(|name| {
                            Self::source_slice_may_contain(
                                parse_result.source(),
                                body.location().start_offset(),
                                body.location().end_offset(),
                                name.as_bytes(),
                            )
                        })
                        && Self::body_calls_with_receiver(&body)
                    {
                        callers.insert(
                            def_node.location().start_offset(),
                            DeferredMethodReplay {
                                is_singleton: method_is_singleton,
                                source_return_dependency_resolved: true,
                                ..DeferredMethodReplay::default()
                            },
                        );
                        continue;
                    }
                    let Some(called_name) = Self::direct_implicit_call_name(&body) else {
                        continue;
                    };
                    let (method_owner, _) = self.const_receiver_method_owner(
                        class_name,
                        &def_node,
                        parse_result,
                        in_singleton_class,
                    );
                    for (owner, is_singleton) in self.registry.resolve_method_call_owners(
                        &method_owner,
                        &called_name,
                        method_is_singleton,
                    ) {
                        let key = (owner.to_string(), called_name.clone(), is_singleton);
                        if changed_callees.contains(&key) {
                            callers.insert(
                                def_node.location().start_offset(),
                                DeferredMethodReplay {
                                    is_singleton: method_is_singleton,
                                    source_return_dependency_resolved: true,
                                    ..DeferredMethodReplay::default()
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Puts back the ivar values a method's first walk changed in place.
    fn undo_first_walk_ivar_mutations(&mut self, class_name: &str, method_name: &str) {
        let Some(mutations) = self
            .ivar_mutations_by_method
            .get(&(class_name.to_string(), method_name.to_string()))
            .cloned()
        else {
            return;
        };
        for (name, before, after) in mutations.into_iter().rev() {
            let Some(current) = self.registry.lookup_ivar_type(class_name, &name) else {
                continue;
            };
            let Some(before) = before else {
                continue;
            };
            if current == after {
                self.registry.replace_ivar_type(class_name, &name, before);
                continue;
            }
            // Another method appended too; take out only the elements this one appended.
            if let (Type::Tuple(before), Type::Tuple(after), Type::Tuple(current)) =
                (&before, &after, &current)
                && after.starts_with(before)
            {
                let mut rest = current.clone();
                let removed_all = after[before.len()..].iter().all(|appended| {
                    rest.iter()
                        .rposition(|element| element == appended)
                        .map(|position| rest.remove(position))
                        .is_some()
                });
                if removed_all {
                    self.registry
                        .replace_ivar_type(class_name, &name, Type::Tuple(rest));
                }
            }
        }
    }

    /// Types a `define_method(:name) { |params| ... }` block again with its callers' argument
    /// types, as a replay does for a `def`.
    fn reinfer_define_method_block(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        is_singleton: bool,
    ) {
        let Some(method_name) = call_node
            .arguments()
            .and_then(|arguments| arguments.arguments().iter().next())
            .and_then(|first| Self::extract_symbol_literal_name(&first))
        else {
            return;
        };
        let Some(block) = call_node.block().and_then(|block| block.as_block_node()) else {
            return;
        };
        let Some(body) = block.body() else {
            return;
        };
        let Some(method_info) = self
            .registry
            .lookup_method_def(class_name, &method_name, is_singleton)
            .cloned()
        else {
            return;
        };
        let param_types: Vec<Type> = {
            let call_sites = self.registry.get_call_sites(class_name);
            let method_call_sites: Vec<&CallSite> = call_sites
                .iter()
                .filter(|site| {
                    site.method_name.as_ref() == method_name
                        && site.method_is_singleton == is_singleton
                })
                .collect();
            self.resolve_param_types_from_grouped_call_sites(
                &method_info.param_infos,
                &method_call_sites,
            )
            .into_iter()
            .map(Type::widen_arg_for_param)
            .collect()
        };
        if param_types.iter().all(|ty| matches!(ty, Type::Untyped)) {
            return;
        }
        let mut scope = Scope {
            method_name: Some(method_name.clone()),
            singleton_dispatch: is_singleton,
            method_context_singleton_dispatch: Some(is_singleton),
            ..Default::default()
        };
        let mut position = 0;
        for param in &method_info.param_infos {
            match param.kind {
                ParamKind::Required | ParamKind::Optional => {
                    let mut ty = param_types.get(position).cloned().unwrap_or(Type::Untyped);
                    if let Some(default_type) = &param.default_type {
                        ty = if ty == Type::Untyped {
                            default_type.clone()
                        } else {
                            ty.union_with(default_type.clone())
                        };
                    }
                    scope.set(&param.name, ty);
                    position += 1;
                }
                ParamKind::Rest => {
                    let element = param_types.get(position).cloned().unwrap_or(Type::Untyped);
                    scope.set(&param.name, Type::Array(Some(Box::new(element))));
                    position += 1;
                }
                // Keywords and blocks keep what the first walk gave them.
                _ => return,
            }
        }
        let saved_replaying = std::mem::replace(&mut self.replaying_method_body, true);
        let implicit_return =
            self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
        self.replaying_method_body = saved_replaying;
        let new_return_type = if scope.return_types.is_empty() {
            implicit_return
        } else {
            let mut all_types = scope.return_types.clone();
            all_types.push(implicit_return);
            Self::merge_reachable_types(all_types)
        };
        if Self::return_reinfer_is_degraded(&method_info.raw_return_type, &new_return_type) {
            return;
        }
        self.registry.update_method_return_type_variant(
            class_name,
            &method_name,
            is_singleton,
            new_return_type,
        );
    }

    fn reinfer_method_body<'b>(
        &mut self,
        class_name: &str,
        def_node: &ruby_prism::DefNode<'b>,
        parse_result: &ParseResult<'b>,
        replay: DeferredMethodReplay,
    ) {
        let method_name = String::from_utf8_lossy(def_node.name().as_slice()).to_string();
        let is_singleton = replay.is_singleton
            || def_node
                .receiver()
                .is_some_and(|r| matches!(r, Node::SelfNode { .. }));

        let method_info = self
            .registry
            .lookup_method_def(class_name, &method_name, is_singleton)
            .cloned();
        let Some(method_info) = method_info else {
            return;
        };
        // Skip if already annotated or no body
        if method_info.rbs_annotated
            || method_info.origin.is_sig()
            || method_info.origin.is_rbs_inline()
        {
            return;
        }

        if Self::def_has_bare_super_default(def_node) {
            self.refresh_bare_super_defaults(class_name, &method_name, is_singleton, def_node);
        }
        let method_info = self
            .registry
            .lookup_method_def(class_name, &method_name, is_singleton)
            .cloned()
            .unwrap_or(method_info);

        let Some(body) = def_node.body() else {
            return;
        };
        // Explicit empty `super()` has a different argument contract from forwarding
        // `super`. Re-run it after parent returns and call-site parameter types settle;
        // otherwise an early ParamRef can permanently capture the child call-site type.
        let has_explicit_empty_super = Self::source_slice_contains_explicit_empty_super(
            parse_result.source(),
            body.location().start_offset(),
            body.location().end_offset(),
        );
        let includer_call_sites = self
            .registry
            .module_call_sites_from_includers(class_name, &method_name);
        if replay.receiver_dependency_resolved {
            for site in &includer_call_sites {
                let mut site = site.clone();
                site.method_is_singleton = is_singleton;
                if !self.registry.get_call_sites(class_name).contains(&site) {
                    self.record_inferred_call_site(class_name, site);
                }
            }
        }
        let has_concrete_call_site = self
            .registry
            .get_call_sites(class_name)
            .iter()
            .filter(|site| {
                site.method_name.as_ref() == method_name && site.method_is_singleton == is_singleton
            })
            .chain(&includer_call_sites)
            .any(|site| {
                site.arg_types.iter().any(|ty| !matches!(ty, Type::Untyped))
                    || site
                        .keyword_arg_types
                        .iter()
                        .any(|(_, ty)| !matches!(ty, Type::Untyped))
                    || site.keyword_rest_shape.is_some()
            });
        let has_hash_splat = Self::source_slice_may_contain(
            parse_result.source(),
            body.location().start_offset(),
            body.location().end_offset(),
            b"**",
        );
        // resolve_method_return_refs runs before backward_propagate, so any other
        // ReceiverMethodRef chains that could be resolved are already resolved.
        if !Self::type_needs_backward_propagation(&method_info.raw_return_type)
            && !has_explicit_empty_super
            && !has_concrete_call_site
            && !has_hash_splat
            && !replay.receiver_dependency_resolved
            && !replay.case_dispatch_needs_replay
            && !replay.source_return_dependency_resolved
            && !replay.records_facts
        {
            return;
        }

        let saved_ctx = self
            .method_body_contexts
            .get(&def_node.location().start_offset())
            .cloned()
            .map(|ctx| self.enter_method_body_context(ctx));

        let (raw_param_types, has_keyword_sites, has_call_site) = {
            let call_sites = self.registry.get_call_sites(class_name);
            let method_call_sites: Vec<&CallSite> = call_sites
                .iter()
                .filter(|site| {
                    site.method_name.as_ref() == method_name
                        && site.method_is_singleton == is_singleton
                })
                .chain(&includer_call_sites)
                .collect();
            let has_call_site = !method_call_sites.is_empty();
            let has_keyword_sites = method_call_sites.iter().any(|site| {
                !site.keyword_arg_types.is_empty() || site.keyword_rest_shape.is_some()
            });
            let resolved_sites: Vec<CallSite> = method_call_sites
                .iter()
                .filter(|site| Self::call_site_contains_method_ref(site))
                .map(|site| self.resolve_call_site_method_refs(class_name, site))
                .collect();
            let mut resolved_iter = resolved_sites.iter();
            let method_call_sites: Vec<&CallSite> = method_call_sites
                .into_iter()
                .map(|site| {
                    if Self::call_site_contains_method_ref(site) {
                        resolved_iter.next().unwrap_or(site)
                    } else {
                        site
                    }
                })
                .collect();
            (
                self.resolve_param_types_from_grouped_call_sites(
                    &method_info.param_infos,
                    &method_call_sites,
                ),
                has_keyword_sites,
                has_call_site,
            )
        };
        // A call that leaves an optional parameter out gives it the default's own value. With
        // no caller known, one may pass another value: the default widens as an argument does.
        let default_value = |default_ty: Type| {
            if has_call_site {
                default_ty
            } else {
                default_ty.widen_arg_for_param()
            }
        };
        let resolved_param_types: Vec<Type> = raw_param_types
            .iter()
            .cloned()
            .map(Type::widen_arg_for_param)
            .collect();
        let has_explicit_keyword_param = |name: &str| {
            method_info.param_infos.iter().any(|param| {
                matches!(
                    param.kind,
                    ParamKind::KeywordRequired | ParamKind::KeywordOptional
                ) && param.name == name
            })
        };

        // Positional resolution ignores keywords; keyword-only methods (and
        // `initialize`) still need a body pass once any call site exists.
        let has_concrete = resolved_param_types
            .iter()
            .any(|t| !matches!(t, Type::Untyped));
        let has_bare_super_default = Self::def_has_bare_super_default(def_node);
        let receiver_replay_can_use_defaults = replay.receiver_dependency_resolved
            && method_info
                .param_infos
                .iter()
                .all(|param| match param.kind {
                    ParamKind::Optional | ParamKind::KeywordOptional => {
                        param.default_type.as_ref().is_some_and(|ty| {
                            has_bare_super_default
                                || !Self::type_needs_backward_propagation(ty)
                                // The class of a module's `self` is as known as a default gets.
                                || ty.module_self_class_owner().is_some()
                        })
                    }
                    ParamKind::Rest | ParamKind::DoubleRest | ParamKind::Block => {
                        has_bare_super_default
                    }
                    _ => false,
                });
        // Calls that passed a parameter were held back for this replay; without callers they see `untyped`.
        let has_suppressed_call_sites = self
            .suppressed_body_call_sites
            .contains_key(&def_node.location().start_offset());
        // A block parameter alone binds nothing from callers.
        let binds_caller_params = !replay.block_forward_resolved
            || method_info
                .param_infos
                .iter()
                .any(|param| param.kind != ParamKind::Block);
        if !method_info.param_infos.is_empty()
            && binds_caller_params
            && !has_concrete
            && !has_keyword_sites
            && !receiver_replay_can_use_defaults
            && !replay.reads_references_only
            && !replay.case_dispatch_needs_replay
            && !has_hash_splat
            && !has_suppressed_call_sites
        {
            if let Some(saved) = saved_ctx {
                self.enter_method_body_context(saved);
            }
            return;
        }

        self.suppressed_body_call_sites
            .remove(&def_node.location().start_offset());
        let mut scope = Scope {
            method_name: Some(method_name.clone()),
            singleton_dispatch: is_singleton,
            method_context_singleton_dispatch: Some(is_singleton),
            ..Default::default()
        };
        scope.active_refinements =
            self.active_refinement_set_at(def_node.location().start_offset());
        let mut defer_body_for_unresolved_keyword_rest_shape = false;
        let mut pos_idx = 0;
        for (param_idx, pi) in method_info.param_infos.iter().enumerate() {
            match pi.kind {
                ParamKind::Required => {
                    if !pi.name.is_empty() {
                        let ty = resolved_param_types
                            .get(pos_idx)
                            .cloned()
                            .unwrap_or(Type::Untyped);
                        scope.set(&pi.name, ty);
                    }
                    pos_idx += 1;
                }
                ParamKind::Optional => {
                    if !pi.name.is_empty() {
                        let mut ty = resolved_param_types
                            .get(pos_idx)
                            .cloned()
                            .unwrap_or(Type::Untyped);
                        if let Some(mut default_ty) = pi.default_type.clone() {
                            if Self::type_contains_param_ref(&default_ty)
                                && let Some(value) =
                                    Self::optional_param_default_node(def_node, &pi.name)
                            {
                                default_ty =
                                    self.infer_node_type(class_name, &value, parse_result, &scope);
                                if !Self::type_needs_backward_propagation(&default_ty) {
                                    self.registry.update_method_param_default_type_variant(
                                        class_name,
                                        &method_name,
                                        is_singleton,
                                        param_idx,
                                        default_ty.clone(),
                                    );
                                }
                            }
                            ty = if ty == Type::Untyped {
                                default_value(default_ty)
                            } else {
                                ty.union_with(default_ty)
                            };
                        }
                        scope.set(&pi.name, ty);
                    }
                    pos_idx += 1;
                }
                ParamKind::Rest => {
                    let elem_ty = resolved_param_types
                        .get(pos_idx)
                        .cloned()
                        .unwrap_or(Type::Untyped);
                    if pi.name.is_empty() {
                        scope.forwarding_rest = Some(Box::new(elem_ty));
                    } else {
                        scope.set(&pi.name, Type::Array(Some(Box::new(elem_ty))));
                    }
                    pos_idx += 1;
                }
                ParamKind::KeywordRequired | ParamKind::KeywordOptional => {
                    if !pi.name.is_empty() {
                        let ty = {
                            let call_sites = self.registry.get_call_sites(class_name);
                            let mut types = Vec::new();
                            for site in call_sites.iter().filter(|site| {
                                site.method_name.as_ref() == method_name
                                    && site.method_is_singleton == is_singleton
                            }) {
                                if let Some(ty) = site
                                    .keyword_arg_types
                                    .iter()
                                    .find(|(name, _)| name.as_ref() == pi.name)
                                    .map(|(_, ty)| ty.clone())
                                {
                                    types.push(ty);
                                }
                            }
                            if types.is_empty() {
                                Type::KeywordParamRef(Sym::new(&pi.name))
                            } else {
                                Type::from_type_vec(types).widen_arg_for_param()
                            }
                        };
                        let ty = if pi.kind == ParamKind::KeywordOptional {
                            if let Some(default_ty) = pi.default_type.clone() {
                                if matches!(ty, Type::Untyped | Type::KeywordParamRef(_)) {
                                    default_value(default_ty)
                                } else {
                                    ty.union_with(default_ty)
                                }
                            } else {
                                ty
                            }
                        } else {
                            ty
                        };
                        scope.set(&pi.name, ty);
                    }
                }
                ParamKind::DoubleRest => {
                    if pi.name.is_empty() {
                        let call_sites = self.registry.get_call_sites(class_name);
                        let mut fields: HashMap<String, Type> = HashMap::new();
                        let mut saw_kw = false;
                        for site in call_sites.iter().filter(|site| {
                            site.method_name.as_ref() == method_name
                                && site.method_is_singleton == is_singleton
                        }) {
                            for (name, ty) in &site.keyword_arg_types {
                                if has_explicit_keyword_param(name.as_ref()) {
                                    continue;
                                }
                                saw_kw = true;
                                fields
                                    .entry(name.as_ref().to_string())
                                    .and_modify(|existing| {
                                        *existing = existing.clone().union_with(ty.clone());
                                    })
                                    .or_insert_with(|| ty.clone());
                            }
                        }
                        if saw_kw {
                            scope.forwarding_kw = Some(Type::Record(
                                fields
                                    .into_iter()
                                    .map(|(name, value)| RecordField {
                                        key: RecordKey::Symbol(name),
                                        value,
                                        optional: false,
                                    })
                                    .collect(),
                            ));
                        }
                    } else {
                        let call_sites = self.registry.get_call_sites(class_name);
                        let mut rest_shapes = Vec::new();
                        for site in call_sites.iter().filter(|site| {
                            site.method_name.as_ref() == method_name
                                && site.method_is_singleton == is_singleton
                        }) {
                            if let Some(shape) = site.keyword_rest_shape.as_deref() {
                                let resolved_shape = self
                                    .registry
                                    .resolve_keyword_rest_shape_for_call_site(site, shape);
                                if Self::type_contains_call_site_param_ref(shape)
                                    && Self::type_contains_untyped(&resolved_shape)
                                {
                                    defer_body_for_unresolved_keyword_rest_shape = true;
                                    continue;
                                }
                                if let Some(variants) =
                                    Self::keyword_record_variants_from_type(&resolved_shape)
                                {
                                    rest_shapes.extend(variants.into_iter().map(|fields| {
                                        Type::Record(
                                            fields
                                                .into_iter()
                                                .filter(|field| match &field.key {
                                                    RecordKey::Symbol(name) => {
                                                        !has_explicit_keyword_param(name)
                                                    }
                                                    RecordKey::String(_) => false,
                                                })
                                                .collect(),
                                        )
                                    }));
                                } else {
                                    rest_shapes.push(Type::Hash(
                                        Some(Box::new(Type::Symbol)),
                                        Some(Box::new(Type::Untyped)),
                                    ));
                                }
                            } else if let Some((_, value)) = site
                                .keyword_arg_types
                                .iter()
                                .find(|(name, _)| name.as_ref() == "*")
                            {
                                rest_shapes.push(Type::Hash(
                                    Some(Box::new(Type::Symbol)),
                                    Some(Box::new(value.clone())),
                                ));
                            } else if !site.keyword_arg_types.is_empty() {
                                rest_shapes.push(Type::Record(
                                    site.keyword_arg_types
                                        .iter()
                                        .filter(|(name, _)| {
                                            !has_explicit_keyword_param(name.as_ref())
                                        })
                                        .map(|(name, ty)| RecordField {
                                            key: RecordKey::Symbol(name.as_ref().to_string()),
                                            value: ty.clone(),
                                            optional: false,
                                        })
                                        .collect(),
                                ));
                            }
                        }
                        let ty = if rest_shapes.is_empty() {
                            Type::Hash(Some(Box::new(Type::Symbol)), Some(Box::new(Type::Untyped)))
                        } else {
                            Type::from_type_vec_preserve_untyped(rest_shapes)
                        };
                        scope.set(&pi.name, ty);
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
        if defer_body_for_unresolved_keyword_rest_shape {
            // Do not merge an interim unknown into the return; an unresolved caller keeps the existing unknown result.
            if let Some(saved) = saved_ctx {
                self.enter_method_body_context(saved);
            }
            return;
        }
        if let Some(params) = def_node.parameters() {
            for (i, param) in params.requireds().iter().enumerate() {
                if let Node::MultiTargetNode { .. } = &param {
                    let ty = raw_param_types.get(i).cloned().unwrap_or(Type::Untyped);
                    Self::bind_destructured_param_target(&param, ty, &mut scope);
                }
            }
        }

        let initialize_ivar_snapshot = if method_name == "initialize" {
            self.registry.snapshot_ivar_types(class_name)
        } else {
            Vec::new()
        };
        self.undo_first_walk_ivar_mutations(class_name, &method_name);

        let saved_replaying = std::mem::replace(&mut self.replaying_method_body, true);
        let saved_active_method_body = replay.records_facts.then(|| {
            self.active_method_body.replace(ActiveMethodBody {
                replayed_facts: Some(Vec::new()),
                ..ActiveMethodBody::default()
            })
        });
        let saved_coverage = (replay.records_facts && self.grades_replayed_sites).then(|| {
            self.coverage_recorder
                .replace(crate::coverage::CoverageRecorder::default())
        });
        let implicit_return =
            self.infer_body_return_type(class_name, &body, parse_result, &mut scope);
        if let Some(saved) = saved_active_method_body {
            let facts = std::mem::replace(&mut self.active_method_body, saved)
                .and_then(|body| body.replayed_facts)
                .unwrap_or_default();
            self.replayed_body_facts
                .insert(def_node.location().start_offset(), facts);
        }
        if let Some(saved) = saved_coverage
            && let Some(recorder) = std::mem::replace(&mut self.coverage_recorder, saved)
        {
            self.replayed_body_sites.insert(
                def_node.location().start_offset(),
                recorder.finish_replayed(),
            );
        }
        self.replaying_method_body = saved_replaying;
        self.refresh_unresolved_yield_param_types(
            class_name,
            &method_name,
            is_singleton,
            &body,
            parse_result,
            &scope,
        );
        if method_name == "initialize" {
            for (name, old) in initialize_ivar_snapshot {
                if !Self::type_needs_backward_propagation(&old) {
                    self.registry.replace_ivar_type(class_name, &name, old);
                } else if let Some(new_ty) = self.registry.lookup_ivar_type(class_name, &name)
                    && let Some(cleaned) = Self::strip_unresolved_type(&new_ty)
                {
                    self.registry.replace_ivar_type(class_name, &name, cleaned);
                }
            }
            if let Some(saved) = saved_ctx {
                self.enter_method_body_context(saved);
            }
            return;
        }
        let new_return_type = if scope.return_types.is_empty() {
            implicit_return
        } else {
            let mut all_types = scope.return_types.clone();
            all_types.push(implicit_return);
            Self::merge_reachable_types(all_types)
        };

        // Refresh the stored return unless the second pass is clearly worse
        // (untyped / pattern-ref / nil-degraded destructure slots).
        let has_single_case_body =
            replay.case_dispatch_needs_replay && Self::is_single_case_method_body(&body);
        let has_single_pattern_if_body = Self::is_single_pattern_if_method_body(&body);
        let can_replay_narrowed_return = has_single_case_body || has_single_pattern_if_body;
        let old_case_return = if can_replay_narrowed_return
            && Self::type_contains_nil(&method_info.raw_return_type)
        {
            self.resolve_receiver_method_refs(&method_info.raw_return_type)
        } else {
            method_info.raw_return_type.clone()
        };
        let exhaustively_narrowed_case_return = can_replay_narrowed_return
            && Self::case_return_replay_is_precise(&old_case_return, &new_return_type);
        let reinfer_degraded =
            Self::return_reinfer_is_degraded(&method_info.raw_return_type, &new_return_type);
        if reinfer_degraded
            && !exhaustively_narrowed_case_return
            && !Self::def_has_bare_super_default(def_node)
        {
            if let Some(saved) = saved_ctx {
                self.enter_method_body_context(saved);
            }
            return;
        }

        // Without positional parameters, the replayed return is still the body's own form.
        let has_positional_params = method_info.param_infos.iter().any(|param| {
            matches!(
                param.kind,
                ParamKind::Required | ParamKind::Optional | ParamKind::Rest
            )
        });
        if !has_positional_params && Self::type_contains_block_return_ref(&new_return_type) {
            self.registry.refresh_param_flows_return(
                class_name,
                &method_name,
                is_singleton,
                &new_return_type,
            );
        }
        self.registry.update_method_return_type_variant(
            class_name,
            &method_name,
            is_singleton,
            new_return_type,
        );
        if let Some(saved) = saved_ctx {
            self.enter_method_body_context(saved);
        }
    }

    /// A replay binds parameters to caller types, so a yield argument that came from a block on
    /// a parameter receiver can now be typed.
    /// A yield slot the replay can type: untyped, or the result of a call on a parameter.
    /// A bare parameter stays, since it renders as a type parameter.
    fn yield_slot_waits_on_replay(slot: &Type) -> bool {
        fn calls_on_param(ty: &Type) -> bool {
            match ty {
                Type::ReceiverMethodRef(receiver, _) => {
                    TypeRegistry::type_contains_param_ref_static(receiver)
                }
                Type::TruthyProjection(inner)
                | Type::FalsyProjection(inner)
                | Type::NonNilProjection(inner)
                | Type::OrWriteReader(inner) => calls_on_param(inner),
                Type::Union(parts) => parts.iter().any(calls_on_param),
                _ => false,
            }
        }
        matches!(slot, Type::Untyped) || calls_on_param(slot)
    }

    fn refresh_unresolved_yield_param_types(
        &mut self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
        body: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        let Some(meta) =
            self.registry
                .lookup_method_block_meta(class_name, method_name, is_singleton)
        else {
            return;
        };
        if !meta.yields
            || !meta
                .yield_param_types
                .iter()
                .any(Self::yield_slot_waits_on_replay)
        {
            return;
        }
        let mut meta = meta.clone();
        // The method body walk already recorded hover and coverage; this scan sees the body again
        // without branch narrowing.
        let observations = self.suspend_source_observations();
        let summary = self.scan_method_body_summary(class_name, body, parse_result, scope);
        self.resume_source_observations(observations);
        let mut changed = false;
        for (slot, types) in meta
            .yield_param_types
            .iter_mut()
            .zip(&summary.yield_param_types)
        {
            if !Self::yield_slot_waits_on_replay(slot) || types.is_empty() {
                continue;
            }
            let ty = Type::from_type_vec(types.clone());
            if !matches!(ty, Type::Untyped) {
                *slot = ty;
                changed = true;
            }
        }
        if changed {
            self.registry
                .set_method_block_meta(class_name, method_name, is_singleton, meta);
        }
    }

    pub(in crate::inference) fn type_contains_nil(ty: &Type) -> bool {
        match ty {
            Type::Nil => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_nil)
            }
            _ => false,
        }
    }

    fn strip_unresolved_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Union(parts) => {
                let kept: Vec<Type> = parts
                    .iter()
                    .filter_map(Self::strip_unresolved_type)
                    .collect();
                match kept.len() {
                    0 => None,
                    1 => kept.into_iter().next(),
                    _ => Some(Type::from_type_vec(kept)),
                }
            }
            // Written by another method; `initialize` replay cannot supersede it.
            Type::ReceiverMethodRef(..) if ty.is_unknown_call_result() => Some(ty.clone()),
            Type::Untyped
            | Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::GlobalVariableRef(_)
            | Type::IvarRef(_)
            | Type::MethodReturnRef(..)
            | Type::BlockYieldRef(..)
            | Type::BlockCallRef(..)
            | Type::SplatRef(_) => None,
            other => Some(other.clone()),
        }
    }

    fn return_reinfer_is_degraded(old: &Type, new: &Type) -> bool {
        if matches!(new, Type::Untyped) || Self::type_contains_unresolved_pattern_ref(new) {
            return true;
        }
        if matches!(new, Type::Nil)
            && !matches!(old, Type::Nil | Type::Untyped)
            && !Self::type_needs_backward_propagation(old)
        {
            return true;
        }
        if Self::type_contains_nil(new)
            && !Self::type_contains_nil(old)
            && matches!(
                old,
                Type::ParamRef(_)
                    | Type::KeywordParamRef(_)
                    | Type::Tuple(_)
                    | Type::PatternIndexRef(..)
                    | Type::PatternRestRef(..)
                    | Type::PatternTrailingRef(..)
                    | Type::BlockYieldRef(..)
                    | Type::PatternKeyRef(..)
                    | Type::PatternKeyRestRef(..)
            )
        {
            return true;
        }
        // Safe navigation / optional chains: keep a first-pass nilable return.
        if Self::type_contains_nil(old) && !Self::type_contains_nil(new) {
            return true;
        }
        match (old, new) {
            (Type::Tuple(old_elems), Type::Tuple(new_elems))
                if old_elems.len() == new_elems.len() =>
            {
                old_elems
                    .iter()
                    .zip(new_elems.iter())
                    .any(|(old_elem, new_elem)| {
                        matches!(new_elem, Type::Nil)
                            && !matches!(old_elem, Type::Nil | Type::Untyped)
                            && !Self::type_needs_backward_propagation(old_elem)
                    })
            }
            _ => false,
        }
    }

    fn case_return_replay_is_precise(old: &Type, new: &Type) -> bool {
        let Type::Union(parts) = old else {
            return false;
        };
        let stable_parts: Vec<Type> = parts
            .iter()
            .filter(|part| {
                !matches!(part, Type::Nil | Type::Untyped)
                    && !Self::type_needs_backward_propagation(part)
            })
            .cloned()
            .collect();
        if stable_parts.len() == parts.len() {
            return false;
        }
        if stable_parts.is_empty() {
            return !matches!(new, Type::Untyped | Type::Todo | Type::Bot)
                && !Self::type_contains_untyped(new)
                && !Self::type_needs_backward_propagation(new);
        }
        Type::from_type_vec(stable_parts) == *new
    }

    fn is_single_case_method_body(body: &Node<'_>) -> bool {
        if matches!(body, Node::CaseNode { .. }) {
            return true;
        }
        let Node::StatementsNode { .. } = body else {
            return false;
        };
        let Some(statements) = body.as_statements_node() else {
            return false;
        };
        let mut nodes = statements.body().iter();
        matches!(nodes.next(), Some(Node::CaseNode { .. })) && nodes.next().is_none()
    }

    fn is_single_pattern_if_method_body(body: &Node<'_>) -> bool {
        let if_node = if let Some(if_node) = body.as_if_node() {
            if_node
        } else if let Some(statements) = body.as_statements_node() {
            let mut nodes = statements.body().iter();
            let Some(node) = nodes.next() else {
                return false;
            };
            if nodes.next().is_some() {
                return false;
            }
            let Some(if_node) = node.as_if_node() else {
                return false;
            };
            if_node
        } else {
            return false;
        };
        if_node.subsequent().is_none()
            && matches!(if_node.predicate(), Node::MatchPredicateNode { .. })
    }

    pub(in crate::inference) fn type_needs_backward_propagation(ty: &Type) -> bool {
        match ty {
            Type::Untyped
            | Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::GlobalVariableRef(_)
            | Type::IvarRef(_)
            | Type::MethodReturnRef(..)
            | Type::BlockCallRef(..) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_needs_backward_propagation)
            }
            Type::Array(Some(inner)) => Self::type_needs_backward_propagation(inner),
            // Elements taken from a part of another method's return wait on that return.
            Type::SplatRef(inner) => {
                Self::type_needs_backward_propagation(inner)
                    || matches!(inner.as_ref(), Type::Tuple(parts)
                        if parts.iter().any(Self::is_part_of_method_return))
            }
            Type::Hash(k, v) => {
                k.as_deref()
                    .is_some_and(Self::type_needs_backward_propagation)
                    || v.as_deref()
                        .is_some_and(Self::type_needs_backward_propagation)
            }
            Type::Tuple(elems) => elems.iter().any(Self::type_needs_backward_propagation),
            Type::Record(fields) => fields
                .iter()
                .any(|f| Self::type_needs_backward_propagation(&f.value)),
            _ => false,
        }
    }

    fn type_contains_unresolved_pattern_ref(ty: &Type) -> bool {
        match ty {
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::PatternKeyRef(subject, _)
            | Type::PatternKeyRestRef(subject, _)
            | Type::SplatRef(subject) => {
                Self::type_needs_backward_propagation(subject)
                    || Self::type_contains_unresolved_pattern_ref(subject)
            }
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_unresolved_pattern_ref)
            }
            Type::Array(Some(inner)) => Self::type_contains_unresolved_pattern_ref(inner),
            Type::Hash(Some(k), Some(v)) => {
                Self::type_contains_unresolved_pattern_ref(k)
                    || Self::type_contains_unresolved_pattern_ref(v)
            }
            Type::Tuple(elems) => elems.iter().any(Self::type_contains_unresolved_pattern_ref),
            Type::Record(fields) => fields
                .iter()
                .any(|f| Self::type_contains_unresolved_pattern_ref(&f.value)),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_unresolved_pattern_ref(receiver)
                    || Self::type_contains_unresolved_pattern_ref(result)
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn type_contains_pattern_ref(ty: &Type) -> bool {
        match ty {
            Type::PatternIndexRef(..)
            | Type::PatternRestRef(..)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_pattern_ref)
            }
            Type::Array(Some(inner)) => Self::type_contains_pattern_ref(inner),
            Type::Hash(Some(k), Some(v)) => {
                Self::type_contains_pattern_ref(k) || Self::type_contains_pattern_ref(v)
            }
            Type::Tuple(elems) => elems.iter().any(Self::type_contains_pattern_ref),
            Type::Record(fields) => fields
                .iter()
                .any(|f| Self::type_contains_pattern_ref(&f.value)),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_pattern_ref(receiver) || Self::type_contains_pattern_ref(result)
            }
            _ => false,
        }
    }
}
