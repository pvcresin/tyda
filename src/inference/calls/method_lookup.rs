//! Finding the method a call reaches on a type.

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_method_on_type(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
    ) -> Type {
        if let Some(records) =
            self.active_record_records_receiver(receiver_type, method_name, false)
        {
            return self.resolve_method_on_type(&records, method_name);
        }
        if method_name == "freeze" {
            return receiver_type.clone();
        }
        if matches!(receiver_type, Type::Singleton(name) if name == "GC") {
            match method_name {
                "disable" | "enable" => return Type::Bool,
                "start" | "compact" => return Type::Nil,
                _ => {}
            }
        }
        if let Some(arel_result) = Self::synthetic_arel_method_return(receiver_type, method_name) {
            return arel_result;
        }
        if self.rails_feature_enabled()
            && !Self::is_unresolved_receiver(receiver_type)
            && matches!(method_name, "to_datetime" | "to_date" | "to_time")
        {
            if let Type::Union(parts) = receiver_type {
                let mut results = Vec::with_capacity(parts.len());
                for part in parts {
                    results.push(self.resolve_method_on_type(part, method_name));
                }
                return Type::from_type_vec_preserve_untyped(results);
            }
            let source_override = match receiver_type {
                Type::Singleton(class_name) => {
                    self.singleton_method_has_source_override(class_name, method_name)
                }
                _ => self
                    .type_to_class_name(receiver_type)
                    .is_some_and(|class_name| {
                        self.instance_method_has_source_override(&class_name, method_name)
                    }),
            } || (Self::is_unresolved_receiver(receiver_type)
                && self.source_method_name_is_defined(method_name));
            if !source_override {
                return plugins::active_support::date_conversion_return(receiver_type, method_name);
            }
        }
        if self.rails_feature_enabled() && method_name == "presence" {
            return Self::rails_presence_return_type(receiver_type);
        }
        if self.rails_feature_enabled() && method_name == "presence_in" {
            return Self::rails_presence_return_type(receiver_type);
        }
        if let Some(result) = self.synthetic_i18n_method_return(receiver_type, method_name) {
            return result;
        }
        if let Some(result) =
            self.synthetic_rails_singleton_method_return(receiver_type, method_name)
        {
            return result;
        }
        if let Some(result) =
            self.synthetic_rails_configuration_method_return(receiver_type, method_name)
        {
            return result;
        }
        if let Some(result) =
            self.synthetic_active_support_cache_store_method_return(receiver_type, method_name)
        {
            return result;
        }
        if let Some(result) =
            self.synthetic_action_controller_helper_method_return(receiver_type, method_name)
        {
            return result;
        }
        if let Some(result) =
            self.synthetic_action_dispatch_request_method_return(receiver_type, method_name)
        {
            return result;
        }
        if self.rails_feature_enabled() {
            if matches!(
                receiver_type,
                Type::Integer | Type::LiteralInteger(_) | Type::Float | Type::LiteralFloat(_)
            ) && method_tables::DURATION_METHODS.contains(&method_name)
                || matches!(receiver_type, Type::Class(name) if name == "Numeric")
                    && method_tables::DURATION_METHODS.contains(&method_name)
            {
                return Type::Class(Sym::new("ActiveSupport::Duration"));
            }
            if let Some(result) =
                self.synthetic_active_support_duration_method_return(receiver_type, method_name)
            {
                return result;
            }
        }
        let unresolved_receiver = Self::is_unresolved_receiver(receiver_type);
        let source_override_needed = method_tables::IDENTITY_METHODS.contains(&method_name)
            || (self.rails_feature_enabled()
                && (matches!(method_name, "blank?" | "present?")
                    || unresolved_receiver && method_name == "to_json"));
        let source_override = source_override_needed
            && (match receiver_type {
                Type::Singleton(class_name) => {
                    self.singleton_method_has_source_override(class_name, method_name)
                }
                _ => self
                    .type_to_class_name(receiver_type)
                    .is_some_and(|class_name| {
                        self.instance_method_has_source_override(&class_name, method_name)
                    }),
            } || (unresolved_receiver && self.source_method_name_is_defined(method_name)));
        if method_tables::IDENTITY_METHODS.contains(&method_name) && !source_override {
            return receiver_type.clone();
        }
        if matches!(receiver_type, Type::Hash(_, _) | Type::Record(_))
            && method_tables::RAILS_HASH_IDENTITY_METHODS.contains(&method_name)
        {
            return receiver_type.clone();
        }
        if self.rails_feature_enabled() && matches!(method_name, "in?" | "exclude?" | "many?") {
            return Type::Bool;
        }
        if self.rails_feature_enabled()
            && method_name == "to_json"
            && unresolved_receiver
            && !source_override
        {
            return Type::String;
        }
        if self.rails_feature_enabled() && method_name == "to_fs" {
            return Type::String;
        }
        if self.rails_feature_enabled()
            && method_name == "to_sentence"
            && matches!(receiver_type, Type::Array(_) | Type::Tuple(_))
        {
            return Type::String;
        }
        if self.rails_feature_enabled() && method_name == "deep_dup" {
            return receiver_type.clone();
        }
        if self.rails_feature_enabled()
            && matches!(method_name, "blank?" | "present?")
            && !source_override
        {
            return Type::Bool;
        }
        let effective_method_name = if self.rails_at_least(6, 0) {
            match method_name {
                "update_attributes" => "update",
                "update_attributes!" => "update!",
                _ => method_name,
            }
        } else {
            method_name
        };
        if let Some(result) =
            self.synthetic_framework_method_return(receiver_type, effective_method_name)
        {
            return result;
        }
        if let Type::Union(parts) = receiver_type {
            let mut resolved: Vec<Type> = Vec::with_capacity(parts.len());
            let mut all: Vec<Type> = Vec::with_capacity(parts.len());
            for member in parts {
                let r = self.resolve_method_on_type(member, effective_method_name);
                let member_lacks_method = matches!(
                    &r,
                    Type::ReceiverMethodRef(recv, m)
                        if recv.as_ref() == member && m.as_str() == effective_method_name
                );
                if !member_lacks_method {
                    resolved.push(r.clone());
                }
                all.push(r);
            }
            if resolved.is_empty() {
                return Type::from_type_vec(all);
            }
            return Type::from_type_vec_preserve_untyped(resolved);
        }
        let class_name = match receiver_type {
            Type::Integer | Type::LiteralInteger(_) => "Integer",
            Type::Float | Type::LiteralFloat(_) => "Float",
            Type::String | Type::LiteralString(_) => "String",
            Type::Symbol | Type::LiteralSymbol(_) => "Symbol",
            Type::Bool => "bool",
            Type::True => "TrueClass",
            Type::False => "FalseClass",
            Type::Nil => "NilClass",
            Type::Array(_) | Type::Tuple(_) => "Array",
            Type::Hash(_, _) | Type::Record(_) => "Hash",
            Type::Class(name) => Self::class_type_base_name(name),
            Type::Generic { base, .. } => base.as_str(),
            Type::Singleton(name) => name.as_str(),
            Type::ParamRef(_) | Type::KeywordParamRef(_) => {
                return Type::Untyped;
            }
            Type::ReceiverMethodRef(_, _)
            | Type::MethodReturnRef(_, _)
            | Type::BlockCallRef(..)
            | Type::PatternIndexRef(_, _)
            | Type::PatternKeyRef(_, _)
            | Type::PatternRestRef(_)
            | Type::PatternTrailingRef(_, _)
            | Type::BlockYieldRef(_, _)
            | Type::PatternKeyRestRef(_, _)
            | Type::SplatRef(_) => {
                return Type::ReceiverMethodRef(
                    Box::new(receiver_type.clone()),
                    Sym::new(method_name),
                );
            }
            _ => return Type::Untyped,
        };
        let is_singleton = matches!(receiver_type, Type::Singleton(_));
        if let Some(result) =
            self.resolve_static_ancestors_return(receiver_type, effective_method_name)
        {
            return result;
        }
        self.ensure_class_available(class_name);
        // gem plugin override hook: supply only the names whose calls to a phantom stub (an undefined gem constant) get resolved to the wrong owner by the universal fallback (Class/Module/Object -> Kernel), e.g. `Oj.load` -> `Kernel#load -> bool`, ahead of signature resolution. The plugin itself judges "the receiver has no real definition of its own", so a real definition still wins.
        if let Some(result) =
            self.dsl_plugin_method_return_override(receiver_type, effective_method_name)
        {
            return result;
        }
        let method_name_for_lookup =
            self.registry
                .canonical_method_name(class_name, effective_method_name, is_singleton);
        if self.stdlib_feature_method_unloaded(class_name, &method_name_for_lookup, is_singleton) {
            return Type::Untyped;
        }
        // A class another file declares may define this class method there, so a core method
        // found here waits for the merged definitions.
        if is_singleton
            && self.other_file_class_method_waits(class_name, &method_name_for_lookup, true)
        {
            return Type::ReceiverMethodRef(Box::new(receiver_type.clone()), Sym::new(method_name));
        }
        let lookup = self.registry.lookup_method_return_type_with_hint(
            class_name,
            &method_name_for_lookup,
            is_singleton,
        );
        let ret = match lookup {
            // A hand-written getter (`def x = @x`) stores its return as a deferred `IvarRef`;
            // resolve it in the class context so `Foo.new.x` yields the ivar's type instead of `untyped`.
            Some(ty) if ty != Type::Untyped => {
                let ty = TypeRegistry::substitute_self_type_pub(&ty, receiver_type);
                self.registry
                    .resolve_deferred_refs_for_context(class_name, is_singleton, &ty)
            }
            Some(_) => self
                .resolve_attr_reader_with_external(
                    class_name,
                    &method_name_for_lookup,
                    is_singleton,
                )
                .unwrap_or(Type::Untyped),
            None => {
                if let Some(return_type) = self.resolve_rbs_no_arg_method_return_on_type(
                    receiver_type,
                    effective_method_name,
                    true,
                ) {
                    return return_type;
                }
                // DSL plugin: fill in a runtime definition only for methods that have no
                // definition in either project code or RBS (a fallback).
                if let Some(result) =
                    self.dsl_plugin_method_return(receiver_type, effective_method_name)
                {
                    return result;
                }
                if self.rails_feature_enabled()
                    && !is_singleton
                    && class_name == "String"
                    && crate::rails::RAILS_STRING_RETURNING_METHODS.contains(&method_name)
                {
                    return Type::String;
                }
                return Type::ReceiverMethodRef(
                    Box::new(receiver_type.clone()),
                    Sym::new(method_name),
                );
            }
        };
        if ret == Type::Untyped {
            // A source method that returns `untyped` replaces the declared method of an ancestor.
            if !self.registry.method_call_has_user_source_definition(
                class_name,
                &method_name_for_lookup,
                is_singleton,
            ) && let Some(return_type) = self.resolve_rbs_no_arg_method_return_on_type(
                receiver_type,
                effective_method_name,
                true,
            ) {
                return return_type;
            }
            if let Some(result) =
                self.dsl_plugin_method_return(receiver_type, effective_method_name)
                && result != Type::Untyped
            {
                return result;
            }
        }
        self.resolve_self_type(&ret, receiver_type)
    }

    pub(in crate::inference) fn resolve_static_ancestors_return(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        if method_name != "ancestors" || !matches!(receiver_type, Type::Singleton(_)) {
            return None;
        }

        let class_name = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&class_name);
        // Load project overrides for the class-object surface without eagerly
        // materializing the standard library just to identify the builtin.
        self.ensure_external_class("Class");
        self.ensure_external_class("Module");
        let ancestors_owner = self
            .registry
            .resolve_method_call_owners(&class_name, method_name, true)
            .into_iter()
            .next();
        let uses_builtin_ancestors = match ancestors_owner {
            Some((owner, owner_is_singleton)) => {
                !owner_is_singleton && matches!(owner.as_str(), "Class" | "Module")
            }
            None => true,
        };
        if !uses_builtin_ancestors {
            return None;
        }

        let needs_object = self
            .registry
            .class_data_for(&class_name)
            .is_some_and(|data| !data.is_module);
        if needs_object {
            self.ensure_class_available("Object");
        }
        self.registry
            .ordered_ancestor_names(&class_name)
            .map(|ancestor_names| {
                Type::Tuple(
                    ancestor_names
                        .into_iter()
                        .map(|name| Type::Singleton(Sym::new(name.as_ref())))
                        .collect(),
                )
            })
    }

    fn synthetic_arel_method_return(receiver_type: &Type, method_name: &str) -> Option<Type> {
        let receiver_class = match receiver_type {
            Type::Class(name) => name.as_str(),
            _ => return None,
        };
        match (receiver_class, method_name) {
            ("Arel", "star") => Some(Type::Class(Sym::new("Arel::Nodes::Node"))),
            ("Arel", "sql") => Some(Type::Class(Sym::new("Arel::Nodes::SqlLiteral"))),
            ("Arel::Nodes::SqlLiteral", "asc")
            | ("Arel::Nodes::SqlLiteral", "desc")
            | ("Arel::Nodes::SqlLiteral", "eq")
            | ("Arel::Nodes::SqlLiteral", "count") => {
                Some(Type::Class(Sym::new("Arel::Nodes::Node")))
            }
            ("Arel::Nodes::SqlLiteral", "to_s") => Some(Type::String),
            ("Arel::Attributes::Attribute", "asc")
            | ("Arel::Attributes::Attribute", "desc")
            | ("Arel::Attributes::Attribute", "sum")
            | ("Arel::Attributes::Attribute", "maximum")
            | ("Arel::Attributes::Attribute", "minimum")
            | ("Arel::Attributes::Attribute", "as")
            | ("Arel::Attributes::Attribute", "matches_any")
            | ("Arel::Attributes::Attribute", "matches_all")
            | ("Arel::Attributes::Attribute", "does_not_match")
            | ("Arel::Attributes::Attribute", "between")
            | ("Arel::Attributes::Attribute", "is_distinct_from")
            | ("Arel::Attributes::Attribute", "not_in") => {
                Some(Type::Class(Sym::new("Arel::Nodes::Node")))
            }
            ("Arel::Table", "[]") => Some(Type::Class(Sym::new("Arel::Attributes::Attribute"))),
            ("Arel::Table", "lower") => Some(Type::Class(Sym::new("Arel::Nodes::Node"))),
            ("Arel::Table", "project") | ("Arel::Table", "where") | ("Arel::Table", "join") => {
                Some(Type::Class(Sym::new("Arel::SelectManager")))
            }
            ("Arel::SelectManager", "project")
            | ("Arel::SelectManager", "where")
            | ("Arel::SelectManager", "join")
            | ("Arel::SelectManager", "on")
            | ("Arel::SelectManager", "order")
            | ("Arel::SelectManager", "take")
            | ("Arel::SelectManager", "skip")
            | ("Arel::SelectManager", "group") => {
                Some(Type::Class(Sym::new("Arel::SelectManager")))
            }
            ("Arel::SelectManager", "to_sql") => Some(Type::String),
            ("Arel::Attributes::Attribute", "lower") => {
                Some(Type::Class(Sym::new("Arel::Attributes::Attribute")))
            }
            ("Arel::Attributes::Attribute", "count")
            | ("Arel::Nodes::Node", "count")
            | ("Arel::Nodes::Node", "desc")
            | ("Arel::Nodes::Node", "asc")
            | ("Arel::Nodes::Node", "or")
            | ("Arel::Nodes::Node", "and") => Some(Type::Class(Sym::new("Arel::Nodes::Node"))),
            ("Arel::Attributes::Attribute", "matches")
            | ("Arel::Attributes::Attribute", "eq")
            | ("Arel::Attributes::Attribute", "not_eq")
            | ("Arel::Attributes::Attribute", "in")
            | ("Arel::Attributes::Attribute", "gt")
            | ("Arel::Attributes::Attribute", "gteq")
            | ("Arel::Attributes::Attribute", "lt")
            | ("Arel::Attributes::Attribute", "lteq") => {
                Some(Type::Class(Sym::new("Arel::Nodes::Node")))
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_receiver_ref_overloaded_return(
        &mut self,
        receiver_type: &Type,
        method_name: &str,
    ) -> Option<Type> {
        let receiver_class = self.type_to_class_name(receiver_type)?;
        self.ensure_class_available(&receiver_class);
        let overloads = self.collect_owned_rbs_overloads(
            &receiver_class,
            method_name,
            matches!(receiver_type, Type::Singleton(_)),
            true,
        );
        if overloads.len() <= 1 {
            return None;
        }

        let receiver_type_args = Self::extract_type_args(receiver_type);
        let mut base_type_vars =
            self.class_type_vars_from_args(&receiver_class, &receiver_type_args);
        Self::seed_enumerable_elem_type_var(
            &receiver_class,
            &receiver_type_args,
            &mut base_type_vars,
        );

        let mut relation_cache = HashMap::new();
        for overload in &overloads {
            let mt = &overload.method_type;
            let Some(matching_param) = mt.function_type.required_positionals.iter().find(|param| {
                self.rbs_param_type_structurally_matches_with_registry_cached(
                    &param.type_,
                    receiver_type,
                    receiver_type,
                    &mut relation_cache,
                )
            }) else {
                continue;
            };

            let mut type_vars = self.class_type_vars_for_method_owner(
                &receiver_class,
                receiver_type,
                &overload.owner_class,
            );
            for (name, ty) in &base_type_vars {
                type_vars.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            self.resolve_type_variable(&matching_param.type_, receiver_type, &mut type_vars);
            if !mt
                .type_params
                .iter()
                .all(|param| type_vars.contains_key(param.as_str()))
            {
                continue;
            }

            let return_type = Self::substitute_rbs_return_type_vars(
                &mt.function_type.return_type,
                &type_vars,
                receiver_type,
            );
            if return_type != Type::Untyped && Self::is_concrete(&return_type) {
                return Some(return_type);
            }
        }

        None
    }

    /// Calls on an unknown receiver stay unresolved however far the chain goes.
    pub(in crate::inference) fn is_unknown_receiver_chain(ty: &Type) -> bool {
        let mut current = ty;
        while let Type::ReceiverMethodRef(receiver, _) = current {
            current = receiver;
        }
        matches!(current, Type::Untyped) && !std::ptr::eq(current, ty)
    }

    /// Shape arms such as `Hash` stay known, so only a reference can resolve to an unknown arm.
    pub(in crate::inference) fn resolution_can_yield_unknown_arm(ty: &Type) -> bool {
        match ty {
            Type::Union(parts) => parts.iter().any(Self::resolution_can_yield_unknown_arm),
            Type::MethodReturnRef(..)
            | Type::BlockCallRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_) => Self::type_contains_receiver_resolution_ref(ty),
            Type::ReceiverMethodRef(..) => !Self::is_unknown_receiver_chain(ty),
            _ => false,
        }
    }

    pub(in crate::inference) fn resolve_self_type(&self, ty: &Type, receiver_type: &Type) -> Type {
        match ty {
            Type::SelfType => receiver_type.clone(),
            Type::InstanceType => Self::rbs_instance_type_for_receiver(receiver_type),
            Type::Union(parts) => {
                let preserve_short_circuit_array_shape =
                    Type::is_short_circuit_array_shape_union(ty);
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|t| self.resolve_self_type(t, receiver_type))
                    .collect();
                if preserve_short_circuit_array_shape && !resolved.contains(&Type::Untyped) {
                    Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                } else {
                    Type::from_type_vec_preserve_untyped(resolved)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|t| self.resolve_self_type(t, receiver_type))
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.resolve_self_type(inner, receiver_type))))
            }
            Type::Hash(Some(k), Some(v)) => Type::Hash(
                Some(Box::new(self.resolve_self_type(k, receiver_type))),
                Some(Box::new(self.resolve_self_type(v, receiver_type))),
            ),
            Type::Tuple(elems) => {
                let resolved: Vec<Type> = elems
                    .iter()
                    .map(|t| self.resolve_self_type(t, receiver_type))
                    .collect();
                Type::Tuple(resolved)
            }
            _ => ty.clone(),
        }
    }

    pub(in crate::inference) fn type_to_class_name(&self, ty: &Type) -> Option<String> {
        match ty {
            Type::Integer | Type::LiteralInteger(_) => Some("Integer".to_string()),
            Type::Float | Type::LiteralFloat(_) => Some("Float".to_string()),
            Type::String | Type::LiteralString(_) => Some("String".to_string()),
            Type::Symbol | Type::LiteralSymbol(_) => Some("Symbol".to_string()),
            Type::Bool => Some("bool".to_string()),
            Type::True => Some("TrueClass".to_string()),
            Type::False => Some("FalseClass".to_string()),
            Type::Nil => Some("NilClass".to_string()),
            Type::Array(_) | Type::Tuple(_) => Some("Array".to_string()),
            Type::Hash(_, _) | Type::Record(_) => Some("Hash".to_string()),
            Type::Class(name) => {
                if let Some(bracket_pos) = name.find('[') {
                    Some(name[..bracket_pos].to_string())
                } else {
                    Some((name.clone()).to_string())
                }
            }
            Type::Generic { base, .. } => Some(base.as_str().to_string()),
            Type::Singleton(name) => Some((name.clone()).to_string()),
            Type::Union(parts) => {
                let mut names = parts
                    .iter()
                    .filter_map(|part| self.type_to_class_name(part));
                let first = names.next()?;
                names.all(|name| name == first).then_some(first)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn singleton_class_names(&self, ty: &Type) -> Vec<String> {
        match ty {
            Type::Singleton(name) => vec![name.to_string()],
            Type::Union(parts) => {
                let mut names = Vec::new();
                for part in parts {
                    for name in self.singleton_class_names(part) {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                names
            }
            _ => Vec::new(),
        }
    }

    /// `Foo.new { ... }` passes the block on to `initialize`.
    pub(in crate::inference) fn infer_initialize_call_block(
        &mut self,
        target_class: &str,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<HoverBlockSig> {
        call_node.block()?;
        let owner = self.initialize_owner_class(target_class)?;
        if !self
            .registry
            .method_call_has_user_source_definition(&owner, "initialize", false)
        {
            return None;
        }
        let mut block_scope = scope.fork_for_block();
        self.infer_user_defined_call_block(
            &owner,
            "initialize",
            false,
            None,
            class_name,
            call_node,
            parse_result,
            &mut block_scope,
        )
    }

    pub(in crate::inference) fn initialize_owner_class(
        &mut self,
        class_name: &str,
    ) -> Option<String> {
        let mut current = class_name.to_string();
        for _ in 0..16 {
            self.ensure_class_available(&current);
            if self
                .registry
                .lookup_method_def(&current, "initialize", false)
                .is_some()
            {
                return Some(current);
            }
            let superclass = self.registry.get_superclass(&current)?.to_string();
            if superclass == current {
                return None;
            }
            current = superclass;
        }
        None
    }

    pub(in crate::inference) fn infer_class_method_result(
        &mut self,
        current_class_name: &str,
        receiver: &Node<'_>,
        receiver_type: &Type,
        parse_result: &ParseResult<'_>,
    ) -> Option<Type> {
        if Self::is_unresolved_receiver(receiver_type) {
            return Some(Type::Untyped);
        }

        if matches!(
            receiver,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            let path = self.resolve_constant_path(receiver, parse_result);
            let bare = path.strip_prefix("::").unwrap_or(&path);
            self.ensure_class_available(bare);
            if self.registry.class_data_for(bare).is_some() {
                return Some(Type::Singleton(Sym::new("Class")));
            }
        }

        // A module's method runs on an object of a class that mixes the module in, which is
        // known only once every file is read.
        if matches!(receiver, Node::SelfNode { .. })
            && let Type::Class(module) = receiver_type
            && self
                .registry
                .class_data_for(module.as_str())
                .is_some_and(|data| data.is_module)
        {
            self.ensure_class_available("Class");
            return Some(Type::module_self_class(*module));
        }

        if let Some(class_name) = Self::static_type_to_class_name(receiver_type) {
            return Some(Type::Singleton(Sym::new(class_name)));
        }

        if matches!(receiver, Node::SelfNode { .. }) {
            return Some(Type::Singleton(Sym::new(current_class_name)));
        }

        None
    }
}
