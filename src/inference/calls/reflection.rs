//! Static reflection calls (`constants`, `instance_variable_get`, `const_get`).

use crate::inference::*;

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn static_const_lookup_implicit_owner(
        &self,
        class_name: &str,
        scope: &Scope,
    ) -> Option<String> {
        if let Some(Type::Singleton(owner)) = &scope.self_override {
            return Some((owner.clone()).to_string());
        }
        (scope.singleton_dispatch || scope.method_name.is_none()).then(|| class_name.to_string())
    }

    pub(in crate::inference) fn static_const_lookup_receiver_owner(
        receiver_type: &Type,
    ) -> Option<String> {
        match receiver_type {
            Type::Singleton(owner) => Some((owner.clone()).to_string()),
            _ => None,
        }
    }

    pub(in crate::inference) fn resolve_static_constants_call(
        &mut self,
        class_name: &str,
        receiver_type: &Type,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let method_name = String::from_utf8_lossy(call_node.name().as_slice());
        if method_name != "constants" || call_node.block().is_some() {
            return None;
        }
        let owner = Self::static_const_lookup_receiver_owner(receiver_type)?;
        let include_inherited =
            self.module_constants_include_inherited(class_name, call_node, parse_result, scope)?;
        self.static_module_constants_type(&owner, include_inherited)
    }

    fn module_constants_include_inherited(
        &mut self,
        class_name: &str,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<bool> {
        let args: Vec<_> = call_node
            .arguments()
            .map(|args| args.arguments().iter().collect())
            .unwrap_or_default();
        match args.as_slice() {
            [] => Some(true),
            [Node::TrueNode { .. }] => Some(true),
            [Node::FalseNode { .. }] => Some(false),
            [arg] => {
                let arg_type = self.infer_node_type(class_name, arg, parse_result, scope);
                let values = Self::literal_bool_variants(&arg_type)?;
                (values.len() == 1).then_some(values[0])
            }
            _ => None,
        }
    }

    fn static_module_constants_type(
        &mut self,
        owner: &str,
        include_inherited: bool,
    ) -> Option<Type> {
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        self.collect_static_module_constant_names(owner, include_inherited, &mut seen, &mut names);
        if names.is_empty() {
            return None;
        }
        names.sort();
        names.dedup();
        let elem = Type::from_type_vec_preserve_untyped(
            names
                .into_iter()
                .map(|name| Type::LiteralSymbol(Sym::new(name)))
                .collect(),
        );
        Some(Type::Array(Some(Box::new(elem))))
    }

    fn collect_static_module_constant_names(
        &mut self,
        owner: &str,
        include_inherited: bool,
        seen: &mut HashSet<String>,
        names: &mut Vec<String>,
    ) {
        if !seen.insert(owner.to_string()) {
            return;
        }
        self.ensure_class_available(owner);

        let owner_path = if owner == "Object" { "" } else { owner };
        for class_name in self.registry.class_names() {
            let Some(name) = Self::direct_nested_constant_name(owner_path, &class_name) else {
                continue;
            };
            if self
                .registry
                .class_data_for(&class_name)
                .is_some_and(|data| data.user_defined)
            {
                names.push(name);
            }
        }

        if let Some(data) = self.registry.class_data_for(owner) {
            names.extend(data.constants.keys().map(|name| name.to_string()));
        }

        if !include_inherited {
            return;
        }

        let Some(data) = self.registry.class_data_for(owner) else {
            return;
        };
        let mixins = data.mixins.clone();
        let superclass = self.registry.get_superclass(owner).map(str::to_string);
        for mixin in mixins {
            if matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend) {
                self.collect_static_module_constant_names(&mixin.module_name, true, seen, names);
            }
        }
        if let Some(superclass) = superclass {
            self.collect_static_module_constant_names(&superclass, true, seen, names);
        }
    }

    pub(in crate::inference) fn direct_nested_constant_name(
        owner_path: &str,
        class_name: &str,
    ) -> Option<String> {
        let rest = if owner_path.is_empty() {
            class_name
        } else {
            class_name.strip_prefix(owner_path)?.strip_prefix("::")?
        };
        (!rest.is_empty() && !rest.contains("::")).then(|| rest.to_string())
    }

    pub(in crate::inference) fn static_class_variable_implicit_owner(
        &self,
        class_name: &str,
        scope: &Scope,
    ) -> Option<String> {
        if let Some(Type::Singleton(owner)) = &scope.self_override {
            return Some((owner.clone()).to_string());
        }
        (scope.singleton_dispatch || scope.method_name.is_none()).then(|| class_name.to_string())
    }

    pub(in crate::inference) fn class_variable_reflection_owners_for_receiver(
        receiver_type: &Type,
    ) -> Vec<String> {
        match receiver_type {
            Type::Union(parts) => {
                let mut owners = Vec::new();
                for part in parts {
                    owners.extend(Self::class_variable_reflection_owners_for_receiver(part));
                }
                owners.sort();
                owners.dedup();
                owners
            }
            Type::Singleton(owner) => vec![(owner.clone()).to_string()],
            _ => Vec::new(),
        }
    }

    pub(in crate::inference) fn implicit_ivar_reflection_context(
        &self,
        class_name: &str,
        scope: &Scope,
    ) -> (String, bool) {
        if let Some(Type::Singleton(owner)) = &scope.self_override {
            return ((owner.clone()).to_string(), true);
        }
        (
            class_name.to_string(),
            scope.singleton_dispatch || scope.method_name.is_none(),
        )
    }

    pub(in crate::inference) fn ivar_reflection_contexts_for_receiver(
        &self,
        receiver_type: &Type,
    ) -> Vec<(String, bool)> {
        match receiver_type {
            Type::Union(parts) => {
                let mut contexts = Vec::new();
                for part in parts {
                    contexts.extend(self.ivar_reflection_contexts_for_receiver(part));
                }
                contexts.sort();
                contexts.dedup();
                contexts
            }
            Type::Singleton(owner) => vec![((owner.clone()).to_string(), true)],
            _ => self
                .type_to_class_name(receiver_type)
                .map(|owner| vec![(owner, false)])
                .unwrap_or_default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_static_ivar_reflection_call(
        &mut self,
        class_name: &str,
        method_name: &str,
        args: &[Node<'_>],
        name_arg_idx: usize,
        contexts: &[(String, bool)],
        fallback_to_current_ivar_ref: bool,
        deferred_receiver: Option<&Type>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let ivar_names = self.static_ivar_names_from_arg(
            class_name,
            args.get(name_arg_idx)?,
            parse_result,
            scope,
        )?;
        match method_name {
            "instance_variable_get" => {
                let mut types = Vec::new();
                for ivar_name in &ivar_names {
                    for (owner, singleton) in contexts {
                        if let Some(ty) =
                            self.lookup_ivar_reflection_type(owner, *singleton, ivar_name)
                            && ty != Type::Untyped
                        {
                            types.push(ty);
                        } else if fallback_to_current_ivar_ref {
                            types.push(Type::IvarRef(Sym::new(ivar_name)));
                        } else if let Some(receiver) = deferred_receiver {
                            types.push(Type::ReceiverMethodRef(
                                Box::new(receiver.clone()),
                                Sym::new(Self::receiver_ivar_reflection_method_name(ivar_name)),
                            ));
                        } else {
                            types.push(Type::Untyped);
                        }
                    }
                    if contexts.is_empty() {
                        if let Some(receiver) = deferred_receiver {
                            types.push(Type::ReceiverMethodRef(
                                Box::new(receiver.clone()),
                                Sym::new(Self::receiver_ivar_reflection_method_name(ivar_name)),
                            ));
                        } else {
                            types.push(Type::Untyped);
                        }
                    }
                }
                Some(Type::from_type_vec_preserve_untyped(types))
            }
            "instance_variable_set" => {
                let value_node = args.get(name_arg_idx + 1)?;
                let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
                if let [ivar_name] = ivar_names.as_slice() {
                    for (owner, singleton) in contexts {
                        self.record_ivar_reflection_write(
                            owner,
                            *singleton,
                            ivar_name,
                            value_type.clone(),
                        );
                    }
                }
                Some(value_type)
            }
            "instance_variable_defined?" => Some(Type::Bool),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn infer_static_class_variable_reflection_call(
        &mut self,
        class_name: &str,
        method_name: &str,
        args: &[Node<'_>],
        name_arg_idx: usize,
        owners: &[String],
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Type> {
        let variable_names = self.static_class_variable_names_from_arg(
            class_name,
            args.get(name_arg_idx)?,
            parse_result,
            scope,
        )?;
        match method_name {
            "class_variable_get" => {
                let mut types = Vec::new();
                if owners.is_empty() {
                    types.push(Type::Untyped);
                } else {
                    for variable_name in &variable_names {
                        for owner in owners {
                            if let Some(ty) = self.current_class_variable_type(owner, variable_name)
                            {
                                types.push(ty);
                            } else {
                                types.push(Type::ReceiverMethodRef(
                                    Box::new(Type::Singleton(Sym::new(owner))),
                                    Sym::new(Self::receiver_class_variable_reflection_method_name(
                                        variable_name,
                                    )),
                                ));
                            }
                        }
                    }
                }
                Some(Type::from_type_vec_preserve_untyped(types))
            }
            "class_variable_set" => {
                let value_node = args.get(name_arg_idx + 1)?;
                let value_type = self.infer_node_type(class_name, value_node, parse_result, scope);
                for variable_name in &variable_names {
                    for owner in owners {
                        self.record_class_variable(owner, variable_name, value_type.clone());
                    }
                }
                Some(value_type)
            }
            "class_variable_defined?" => Some(Type::Bool),
            _ => None,
        }
    }

    fn receiver_ivar_reflection_method_name(ivar_name: &str) -> String {
        format!("__tyda_instance_variable_get__:{ivar_name}")
    }

    fn receiver_class_variable_reflection_method_name(variable_name: &str) -> String {
        format!("__tyda_class_variable_get__:{variable_name}")
    }

    fn static_ivar_names_from_type(ty: &Type) -> Option<Vec<String>> {
        let names = Self::static_dispatch_names_from_type(ty)?;
        names
            .iter()
            .all(|name| Self::is_static_ivar_name(name))
            .then_some(names)
    }

    fn static_class_variable_names_from_type(ty: &Type) -> Option<Vec<String>> {
        let names = Self::static_dispatch_names_from_type(ty)?;
        names
            .iter()
            .all(|name| Self::is_static_class_variable_name(name))
            .then_some(names)
    }

    fn static_ivar_names_from_arg(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        if let Some(names) = self
            .static_names_from_interpolated_arg(class_name, name_node, parse_result, scope)
            .filter(|names| names.iter().all(|name| Self::is_static_ivar_name(name)))
        {
            return Some(names);
        }

        if let Some(name) = Self::extract_symbol_literal_name(name_node)
            && Self::is_static_ivar_name(&name)
        {
            return Some(vec![name]);
        }

        if let Some(local_name) = Self::extract_local_var_name(name_node)
            && let Some(names) = scope
                .get(&local_name)
                .and_then(Self::static_ivar_names_from_type)
        {
            return Some(names);
        }

        let ty = self.infer_node_type(class_name, name_node, parse_result, scope);
        Self::static_ivar_names_from_type(&ty)
    }

    fn static_class_variable_names_from_arg(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        if let Some(names) = self
            .static_names_from_interpolated_arg(class_name, name_node, parse_result, scope)
            .filter(|names| {
                names
                    .iter()
                    .all(|name| Self::is_static_class_variable_name(name))
            })
        {
            return Some(names);
        }

        if let Some(name) = Self::extract_symbol_literal_name(name_node)
            && Self::is_static_class_variable_name(&name)
        {
            return Some(vec![name]);
        }

        if let Some(local_name) = Self::extract_local_var_name(name_node)
            && let Some(names) = scope
                .get(&local_name)
                .and_then(Self::static_class_variable_names_from_type)
        {
            return Some(names);
        }

        let ty = self.infer_node_type(class_name, name_node, parse_result, scope);
        Self::static_class_variable_names_from_type(&ty)
    }

    fn static_dispatch_names_from_type(ty: &Type) -> Option<Vec<String>> {
        fn collect(ty: &Type, names: &mut Vec<String>) -> bool {
            match ty {
                Type::LiteralSymbol(name) => {
                    if name.is_empty() {
                        return false;
                    }
                    names.push(name.to_string());
                    true
                }
                Type::LiteralString(name) => {
                    if name.is_empty() {
                        return false;
                    }
                    names.push(name.clone());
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

    pub(crate) fn static_dispatch_names_from_arg(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        if let Some(names) =
            self.static_names_from_interpolated_arg(class_name, name_node, parse_result, scope)
        {
            return Some(names);
        }

        if let Some(name) = Self::extract_symbol_literal_name(name_node)
            && !name.is_empty()
        {
            return Some(vec![name]);
        }

        if let Some(local_name) = Self::extract_local_var_name(name_node) {
            return scope
                .get(&local_name)
                .and_then(Self::static_dispatch_names_from_type);
        }

        if let Some(call) = name_node.as_call_node()
            && call.receiver().is_none()
            && call.arguments().is_none()
            && call.block().is_none()
        {
            let name = String::from_utf8_lossy(call.name().as_slice());
            if matches!(name.as_ref(), "__method__" | "__callee__") {
                return scope
                    .method_name
                    .as_ref()
                    .map(|method_name| vec![method_name.clone()]);
            }
        }

        let ty = self.infer_node_type(class_name, name_node, parse_result, scope);
        Self::static_dispatch_names_from_type(&ty)
    }

    fn static_names_from_interpolated_arg(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        let values = match name_node {
            Node::InterpolatedStringNode { .. } => {
                let interpolated = name_node.as_interpolated_string_node()?;
                self.infer_interpolated_literal_values(
                    class_name,
                    interpolated.parts(),
                    parse_result,
                    scope,
                )
            }
            Node::InterpolatedSymbolNode { .. } => {
                let interpolated = name_node.as_interpolated_symbol_node()?;
                self.infer_interpolated_literal_values(
                    class_name,
                    interpolated.parts(),
                    parse_result,
                    scope,
                )
            }
            _ => return None,
        }?;
        let mut names: Vec<String> = values.into_iter().filter(|name| !name.is_empty()).collect();
        if names.is_empty() {
            return None;
        }
        names.sort();
        names.dedup();
        Some(names)
    }

    fn static_const_lookup_names_from_type(ty: &Type) -> Option<Vec<String>> {
        let names = Self::static_dispatch_names_from_type(ty)?;
        names
            .iter()
            .all(|name| Self::is_static_constant_lookup_name(name))
            .then_some(names)
    }

    fn static_const_lookup_names_from_arg(
        &mut self,
        class_name: &str,
        name_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<String>> {
        if let Some(name) = Self::extract_symbol_literal_name(name_node)
            && Self::is_static_constant_lookup_name(&name)
        {
            return Some(vec![name]);
        }

        if let Some(local_name) = Self::extract_local_var_name(name_node)
            && let Some(names) = scope
                .get(&local_name)
                .and_then(Self::static_const_lookup_names_from_type)
        {
            return Some(names);
        }

        let ty = self.infer_node_type(class_name, name_node, parse_result, scope);
        Self::static_const_lookup_names_from_type(&ty)
    }

    pub(in crate::inference) fn push_method_name_argument_definition_snapshot_if_literal(
        &mut self,
        source: &[u8],
        name_node: &Node<'_>,
        receiver_type: Type,
        method_name: &str,
    ) {
        if Self::extract_symbol_literal_name(name_node).as_deref() == Some(method_name) {
            self.push_method_name_argument_definition_snapshot(
                source,
                name_node,
                receiver_type,
                method_name,
            );
        }
    }

    pub(in crate::inference) fn add_static_dispatch_call_sites(
        &mut self,
        target: StaticDispatchCallSiteTarget<'_>,
        call_node: &ruby_prism::CallNode<'_>,
        parse_result: &ParseResult<'_>,
        class_name: &str,
        scope: &Scope,
    ) {
        if target.method_names.is_empty() {
            return;
        }

        let (arg_types, kw_types) =
            self.collect_call_arg_types_with_kw_skip(call_node, parse_result, class_name, scope, 1);

        for target_method in target.method_names {
            let block = if target.method_names.len() == 1 {
                let mut block_scope = scope.fork_for_block();
                self.infer_user_defined_call_block(
                    target.class_name,
                    target_method,
                    target.method_is_singleton,
                    None,
                    class_name,
                    call_node,
                    parse_result,
                    &mut block_scope,
                )
            } else {
                None
            };
            let caller_context = Self::call_site_caller_context(
                class_name, scope, &arg_types, &kw_types, None, &block,
            );
            self.record_inferred_call_site_at(
                target.class_name,
                CallSite {
                    method_name: target_method.clone().into(),
                    method_is_singleton: target.method_is_singleton,
                    arg_types: arg_types.clone(),
                    keyword_arg_types: kw_types
                        .iter()
                        .map(|(name, ty)| (name.clone().into(), ty.clone()))
                        .collect(),
                    keyword_rest_shape: None,
                    block: block.map(Box::new),
                    caller_context,
                    open_splat: None,
                    self_call: false,
                },
                Self::fact_span(&call_node.location()),
            );
        }
    }

    pub(in crate::inference) fn is_static_ivar_name(name: &str) -> bool {
        let mut chars = name.chars();
        if chars.next() != Some('@') || chars.as_str().starts_with('@') {
            return false;
        }
        let Some(first) = chars.next() else {
            return false;
        };
        (first == '_' || first.is_ascii_alphabetic())
            && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
    }

    pub(in crate::inference) fn is_static_class_variable_name(name: &str) -> bool {
        let Some(rest) = name.strip_prefix("@@") else {
            return false;
        };
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        (first == '_' || first.is_ascii_alphabetic())
            && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
    }

    fn lookup_ivar_reflection_type(
        &self,
        owner: &str,
        singleton_context: bool,
        ivar_name: &str,
    ) -> Option<Type> {
        let raw = if singleton_context {
            self.singleton_ivars
                .get(&(owner.to_string(), ivar_name.to_string()))
                .map(|types| Type::from_type_vec_preserve_untyped(types.clone()))
                .or_else(|| self.registry.lookup_singleton_ivar_type(owner, ivar_name))
        } else {
            self.registry.lookup_ivar_type(owner, ivar_name)
        };
        match raw {
            Some(Type::ParamRef(_) | Type::KeywordParamRef(_)) if !singleton_context => self
                .registry
                .infer_attr_type_from_initialize(owner, ivar_name),
            Some(Type::Untyped) | None if !singleton_context => self
                .registry
                .infer_attr_type_from_initialize(owner, ivar_name),
            Some(ty) => Some(self.registry.resolve_deferred_refs_for_context(
                owner,
                singleton_context,
                &ty,
            )),
            None => None,
        }
    }

    fn record_ivar_reflection_write(
        &mut self,
        owner: &str,
        singleton_context: bool,
        ivar_name: &str,
        value_type: Type,
    ) {
        if singleton_context {
            self.record_singleton_ivar(owner, ivar_name, value_type);
        } else {
            self.add_instance_ivar_write(owner, ivar_name, value_type, None);
        }
    }

    fn const_lookup_inherits(args: &[Node<'_>], inherit_arg_idx: usize) -> Option<bool> {
        match args.get(inherit_arg_idx) {
            None => Some(true),
            Some(Node::TrueNode { .. }) => Some(true),
            Some(Node::FalseNode { .. }) => Some(false),
            Some(_) => None,
        }
    }

    fn const_lookup_path(owner: &str, const_name: &str) -> String {
        if const_name.starts_with("::") {
            const_name.to_string()
        } else if owner == "Object" {
            format!("::{const_name}")
        } else {
            crate::sym::join_scope(owner, const_name)
        }
    }

    fn lookup_direct_constant_part(&mut self, owner: &str, const_name: &str) -> Option<Type> {
        self.ensure_class_available(owner);
        if let Some(ty) = self.registry.lookup_constant_type(owner, const_name) {
            return Some(ty);
        }

        let nested = if owner == "Object" {
            const_name.to_string()
        } else {
            crate::sym::join_scope(owner, const_name)
        };
        self.ensure_class_available(&nested);
        if Self::is_real_class_data(&self.registry, &nested) {
            return Some(Type::Singleton(Sym::new(nested)));
        }

        if owner == "Object"
            && let Some(ty) = self.constants.get(const_name).cloned()
        {
            return Some(ty);
        }

        None
    }

    fn lookup_direct_constant_path(&mut self, owner: &str, const_name: &str) -> Option<Type> {
        let mut current_owner = if const_name.starts_with("::") {
            "Object".to_string()
        } else {
            owner.to_string()
        };
        let mut parts = const_name
            .trim_scope_prefix()
            .split("::")
            .filter(|part| !part.is_empty())
            .peekable();

        while let Some(part) = parts.next() {
            let ty = self.lookup_direct_constant_part(&current_owner, part)?;
            if parts.peek().is_none() {
                return Some(ty);
            }
            current_owner = match ty {
                Type::Singleton(name) | Type::Class(name) => name.to_string(),
                _ => return None,
            };
        }

        None
    }

    fn resolve_static_const_lookup(
        &mut self,
        owner: &str,
        const_name: &str,
        inherit: bool,
        class_context: &str,
    ) -> Option<Type> {
        if inherit {
            let path = Self::const_lookup_path(owner, const_name);
            let ty = self.resolve_constant_type_in_scope(&path, class_context);
            (!matches!(ty, Type::Untyped)).then_some(ty)
        } else {
            self.lookup_direct_constant_path(owner, const_name)
        }
    }

    pub(in crate::inference) fn infer_static_const_lookup_call(
        &mut self,
        call: StaticConstLookupCall<'_, '_>,
    ) -> Option<Type> {
        if !matches!(call.method_name, "const_get" | "const_defined?") {
            return None;
        }
        let const_names = self.static_const_lookup_names_from_arg(
            call.class_context,
            call.args.get(call.const_name_arg_idx)?,
            call.parse_result,
            call.scope,
        )?;
        let inherit = Self::const_lookup_inherits(call.args, call.const_name_arg_idx + 1)?;
        if call.args.len() > call.const_name_arg_idx + 2 {
            return None;
        }

        let mut resolved = Vec::new();
        let mut saw_missing = false;
        for const_name in const_names {
            if let Some(ty) = self.resolve_static_const_lookup(
                call.owner,
                &const_name,
                inherit,
                call.class_context,
            ) {
                resolved.push(ty);
            } else {
                saw_missing = true;
            }
        }

        match call.method_name {
            "const_get" => {
                if saw_missing {
                    resolved.push(Type::Untyped);
                }
                Some(Type::from_type_vec_preserve_untyped(resolved))
            }
            "const_defined?" => Some(if !saw_missing { Type::True } else { Type::Bool }),
            _ => None,
        }
    }

    pub(in crate::inference) fn infer_static_constantize_call(
        &mut self,
        method_name: &str,
        receiver_type: &Type,
        class_context: &str,
    ) -> Option<Type> {
        if !self.rails_feature_enabled()
            || !matches!(method_name, "constantize" | "safe_constantize")
        {
            return None;
        }

        let names = Self::literal_string_variants(receiver_type)?;
        let mut resolved = Vec::new();
        let mut saw_missing = false;
        for name in names {
            if let Some(ty) = self.resolve_static_const_lookup("Object", &name, true, class_context)
            {
                resolved.push(ty);
            } else {
                saw_missing = true;
            }
        }

        if method_name == "safe_constantize" {
            if saw_missing || resolved.is_empty() {
                resolved.push(Type::Nil);
            }
            Some(Type::from_type_vec_preserve_untyped(resolved))
        } else if resolved.is_empty() {
            Some(Type::Untyped)
        } else {
            if saw_missing {
                resolved.push(Type::Untyped);
            }
            Some(Type::from_type_vec_preserve_untyped(resolved))
        }
    }
}
