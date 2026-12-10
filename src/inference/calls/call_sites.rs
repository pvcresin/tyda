//! Recording call sites for later parameter inference.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn type_contains_call_site_param_ref(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_) | Type::KeywordParamRef(_) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::type_contains_call_site_param_ref)
            }
            Type::Array(Some(inner)) => Self::type_contains_call_site_param_ref(inner),
            Type::Hash(Some(key), Some(value)) => {
                Self::type_contains_call_site_param_ref(key)
                    || Self::type_contains_call_site_param_ref(value)
            }
            Type::Hash(Some(key), None) => Self::type_contains_call_site_param_ref(key),
            Type::Hash(None, Some(value)) => Self::type_contains_call_site_param_ref(value),
            Type::Tuple(elems) => elems.iter().any(Self::type_contains_call_site_param_ref),
            Type::Record(fields) => fields
                .iter()
                .any(|field| Self::type_contains_call_site_param_ref(&field.value)),
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _)
            | Type::SplatRef(subject) => Self::type_contains_call_site_param_ref(subject),
            Type::PatternKeyRef(subject, _) | Type::PatternKeyRestRef(subject, _) => {
                Self::type_contains_call_site_param_ref(subject)
            }
            Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject) => Self::type_contains_call_site_param_ref(subject),
            Type::ReceiverMethodRef(receiver_type, _) => {
                Self::type_contains_call_site_param_ref(receiver_type)
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                Self::type_contains_call_site_param_ref(receiver)
                    || Self::type_contains_call_site_param_ref(result)
            }
            Type::Proc(proc_type) => {
                Self::type_contains_call_site_param_ref(&proc_type.return_type)
            }
            _ => false,
        }
    }

    pub(in crate::inference) fn call_site_caller_context(
        class_name: &str,
        scope: &Scope,
        arg_types: &[Type],
        keyword_arg_types: &HashMap<String, Type>,
        keyword_rest_shape: Option<&Type>,
        block: &Option<HoverBlockSig>,
    ) -> Option<Box<CallSiteCallerContext>> {
        let method_name = scope.method_name.as_ref()?;
        if arg_types.is_empty()
            && keyword_arg_types.is_empty()
            && keyword_rest_shape.is_none()
            && block.is_none()
        {
            return None;
        }
        // An ivar argument is read in the caller's class, which may differ from the target's.
        let needs_context = arg_types.iter().any(|ty| {
            Self::type_contains_call_site_param_ref(ty) || TypeRegistry::type_contains_ivar_ref(ty)
        }) || keyword_arg_types
            .values()
            .any(Self::type_contains_call_site_param_ref)
            || keyword_rest_shape.is_some_and(Self::type_contains_call_site_param_ref)
            || block.as_ref().is_some_and(|block| {
                block
                    .params
                    .iter()
                    .any(|param| Self::type_contains_call_site_param_ref(&param.param_type))
                    || Self::type_contains_call_site_param_ref(&block.return_type)
            });
        needs_context.then(|| {
            Box::new(CallSiteCallerContext {
                class_name: class_name.into(),
                method_name: method_name.clone().into(),
                method_is_singleton: scope.singleton_dispatch,
            })
        })
    }

    /// The caller context a call needs: when its arguments refer to the caller's parameters, or
    /// when it feeds a generated attr writer of the caller's own class.
    pub(in crate::inference) fn call_site_caller_context_for_target(
        &self,
        call_site: TargetedCallSite<'_>,
    ) -> Option<Box<CallSiteCallerContext>> {
        let TargetedCallSite {
            target_class,
            method_name,
            method_is_singleton,
            caller_class,
            scope,
            arg_types,
            keyword_arg_types,
            block,
        } = call_site;
        let caller_context = Self::call_site_caller_context(
            caller_class,
            scope,
            arg_types,
            keyword_arg_types,
            None,
            block,
        );
        if caller_context.is_some() {
            return caller_context;
        }
        if caller_class != target_class {
            return None;
        }
        let caller_method = scope.method_name.as_ref()?;
        let is_generated_attr_writer = self
            .registry
            .lookup_method_def(target_class, method_name, method_is_singleton)
            .is_some_and(|method| {
                method.attr_ivar.is_some() && method.name.ends_with('=') && !method.has_annotation()
            });
        is_generated_attr_writer.then(|| {
            Box::new(CallSiteCallerContext {
                class_name: caller_class.into(),
                method_name: caller_method.clone().into(),
                method_is_singleton: scope.singleton_dispatch,
            })
        })
    }

    fn call_site_contains_param_ref(call_site: &CallSite) -> bool {
        call_site
            .arg_types
            .iter()
            .any(Self::type_contains_call_site_param_ref)
            || call_site
                .keyword_arg_types
                .values()
                .any(Self::type_contains_call_site_param_ref)
            || call_site.block.as_ref().is_some_and(|block| {
                block
                    .params
                    .iter()
                    .any(|param| Self::type_contains_call_site_param_ref(&param.param_type))
                    || Self::type_contains_call_site_param_ref(&block.return_type)
            })
    }

    /// Notes a fact the active method body records at a source site. A replay that records
    /// its facts keeps every one. The first pass keeps a fact that holds a block value
    /// waiting for a definition.
    pub(in crate::inference) fn note_body_fact(
        &mut self,
        span: Option<(usize, usize)>,
        record: impl FnOnce() -> BodyFactRecord,
    ) {
        let (Some(span), Some(body)) = (span, self.active_method_body.as_mut()) else {
            return;
        };
        let fact = BodyFact {
            span,
            record: record(),
        };
        if let Some(facts) = body.replayed_facts.as_mut() {
            facts.push(fact);
        } else if fact.holds_block_yield_ref() && !body.block_value_facts.contains(&fact) {
            body.block_value_facts.push(fact);
        }
    }

    pub(in crate::inference) fn record_inferred_call_site(
        &mut self,
        class_name: &str,
        call_site: CallSite,
    ) {
        self.record_inferred_call_site_at(class_name, call_site, None);
    }

    /// `record_inferred_call_site` for the call at `span` in the source.
    pub(in crate::inference) fn record_inferred_call_site_at(
        &mut self,
        class_name: &str,
        mut call_site: CallSite,
        span: Option<(usize, usize)>,
    ) {
        if call_site.caller_context.is_none()
            && call_site
                .keyword_rest_shape
                .as_deref()
                .is_some_and(Self::type_contains_call_site_param_ref)
        {
            // The syntax walk cannot resolve method-local ParamRefs; body replay records them with caller context.
            call_site.keyword_rest_shape = None;
        }
        if self.dispatching_typed_receiver_arm {
            return;
        }
        self.note_body_fact(span, || BodyFactRecord::CallSite {
            class_name: Sym::new(class_name),
            site: call_site.clone(),
        });
        if self.suppress_body_call_sites && Self::call_site_contains_param_ref(&call_site) {
            let is_self_call = call_site.caller_context.as_ref().is_some_and(|ctx| {
                ctx.class_name.as_ref() == class_name
                    && ctx.method_name == call_site.method_name
                    && ctx.method_is_singleton == call_site.method_is_singleton
            });
            if !is_self_call && let Some(body) = self.active_method_body.as_mut() {
                body.suppressed_call_sites
                    .push((class_name.to_string(), call_site));
            }
            return;
        }
        if self.suppress_external_merge {
            self.registry
                .drop_superseded_block_call_sites(class_name, &call_site);
        }
        self.registry.add_call_site(class_name, call_site);
    }
}
