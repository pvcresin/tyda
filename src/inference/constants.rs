//! Constant lookup, namespaces, constant aliases, and constant definition targets.

use super::*;

enum NamespaceLookup {
    Namespace(String),
    Value,
    Missing,
}

impl<'a> InferenceEngine<'a> {
    pub(in crate::inference) fn resolve_alias_assignment_source(
        &self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<(AliasTarget, Type)> {
        match node {
            Node::LocalVariableReadNode { .. } => {
                let read = node.as_local_variable_read_node()?;
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let ty = scope.get(&name)?.clone();
                Some((scope.resolve_alias_target(&name), ty))
            }
            Node::InstanceVariableReadNode { .. } => {
                let read = node.as_instance_variable_read_node()?;
                let name = String::from_utf8_lossy(read.name().as_slice()).to_string();
                let ty = self.current_ivar_type(class_name, scope, &name)?;
                let ty = if Self::ivar_value_names_writer_param(&ty) {
                    Type::IvarRef(Sym::new(&name))
                } else {
                    ty
                };
                Some((AliasTarget::Ivar(name), ty))
            }
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                let name = self.resolve_constant_path(node, parse_result);
                let (owner, const_name, ty) =
                    self.resolve_mutable_constant_alias_target(class_name, &name)?;
                Some((
                    AliasTarget::Constant {
                        owner,
                        name: const_name,
                    },
                    ty,
                ))
            }
            _ => None,
        }
    }

    fn resolve_mutable_constant_alias_target(
        &self,
        class_name: &str,
        name: &str,
    ) -> Option<(String, String, Type)> {
        let candidates = if name.starts_with("::") {
            vec![name.trim_scope_prefix().to_string()]
        } else {
            Self::scoped_constant_candidates(name, class_name)
        };
        for candidate in candidates {
            if let Some(ty) = self.constants.get(&candidate).cloned() {
                let (owner, const_name) = Self::constant_owner_and_name(&candidate);
                return Some((owner, const_name, ty));
            }
        }
        None
    }

    pub(in crate::inference) fn constant_owner_and_name(path: &str) -> (String, String) {
        let normalized = path.trim_scope_prefix();
        normalized
            .rsplit_once("::")
            .map(|(owner, name)| {
                let owner = if owner.is_empty() { "Object" } else { owner };
                (owner.to_string(), name.to_string())
            })
            .unwrap_or_else(|| ("Object".to_string(), normalized.to_string()))
    }

    fn lexical_scope_excludes_object(&self, class_context: &str) -> bool {
        if class_context.is_empty() {
            return false;
        }
        let mut current = class_context;
        let mut depth = 0;
        loop {
            if depth > 16 {
                return false;
            }
            depth += 1;
            if current == "BasicObject" {
                return true;
            }
            match self.registry.get_superclass(current) {
                Some("Object") => return false,
                Some(parent) => current = parent,
                None => return false,
            }
        }
    }

    fn resolve_constant_alias_target(&self, name: &str, class_context: &str) -> Option<String> {
        let mut current = name.to_string();
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..16 {
            if seen.contains(&current) {
                return None;
            }
            seen.push(current.clone());
            let stored = self.constants.get(&current).cloned().or_else(|| {
                Self::scoped_constant_candidates(&current, class_context)
                    .into_iter()
                    .find_map(|cand| self.constants.get(&cand).cloned())
            })?;
            match stored {
                Type::Singleton(target) | Type::Class(target) => {
                    if target == current {
                        return None;
                    }
                    if Self::is_real_class_data(&self.registry, &target) {
                        return Some(target.to_string());
                    }
                    current = target.to_string();
                }
                _ => return None,
            }
        }
        None
    }

    /// `Point = Struct.new(:x)` / `Data.define` defines the class `Point`. Returns false for
    /// any other value.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::inference) fn collect_struct_class_constant(
        &mut self,
        class_name: &str,
        const_name: &str,
        value: &Node<'_>,
        loc: SourceLocation,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) -> bool {
        let generate_writer = if Self::is_struct_new_call(value, parse_result) {
            true
        } else if self.supports_data_define() && Self::is_data_define_call(value, parse_result) {
            false
        } else {
            return false;
        };
        let full_name = if class_name == "Object" {
            const_name.to_string()
        } else {
            crate::sym::join_scope(class_name, const_name)
        };
        let call = value.as_call_node().expect("must be CallNode");
        self.collect_struct_new_members(&full_name, &call, parse_result, comments, generate_writer);
        self.registry.record_source_definition(&full_name, loc);
        if let Some(ref fp) = self.file_path {
            self.registry.set_file_path(&full_name, fp);
        }
        let ty = Type::Singleton(Sym::new(&full_name));
        if class_name == "Object" {
            self.constants.insert(full_name, ty);
        } else {
            self.insert_class_body_constant(class_name, const_name, ty);
        }
        true
    }

    /// `Point ||= Struct.new(:x)` defines the class like `Point = Struct.new(:x)`.
    pub(in crate::inference) fn collect_struct_or_write_constant(
        &mut self,
        class_name: &str,
        node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        comments: &[RbsComment],
    ) -> bool {
        let Some(write_node) = node.as_constant_or_write_node() else {
            return false;
        };
        let const_name = String::from_utf8_lossy(write_node.name().as_slice()).to_string();
        let loc = offset_to_location(parse_result.source(), write_node.location().start_offset());
        self.collect_struct_class_constant(
            class_name,
            &const_name,
            &write_node.value(),
            loc,
            parse_result,
            comments,
        )
    }

    pub(in crate::inference) fn insert_class_body_constant(
        &mut self,
        class_name: &str,
        const_name: &str,
        ty: Type,
    ) {
        self.constants
            .insert(crate::sym::join_scope(class_name, const_name), ty.clone());
        if class_name == "Object" {
            self.constants.insert(const_name.to_string(), ty);
        }
    }

    pub(in crate::inference) fn cache_constant_name_sequence(
        &mut self,
        class_name: &str,
        const_name: &str,
        value: &Node<'_>,
        parse_result: &ParseResult<'_>,
    ) {
        if let Some(names) = self.static_name_sequence_from_node(class_name, value, parse_result) {
            let key = Self::qualified_constant_name(class_name, const_name);
            self.constant_name_sequences.insert(key, names);
        }
    }

    pub(in crate::inference) fn lookup_cached_constant_name_sequence(
        &self,
        const_path: &str,
        class_context: &str,
    ) -> Option<Vec<String>> {
        if self.constant_name_sequences.is_empty() {
            return None;
        }
        let bare = const_path.strip_prefix("::").unwrap_or(const_path);
        if (const_path.starts_with("::") || bare.contains("::"))
            && let Some(names) = self.constant_name_sequences.get(bare)
        {
            return Some(names.clone());
        }
        for candidate in Self::scoped_constant_candidates(bare, class_context) {
            if let Some(names) = self.constant_name_sequences.get(&candidate) {
                return Some(names.clone());
            }
        }
        None
    }

    pub(in crate::inference) fn qualified_constant_name(owner: &str, const_name: &str) -> String {
        if owner == "Object" {
            const_name.to_string()
        } else {
            crate::sym::join_scope(owner, const_name)
        }
    }

    fn resolve_nested_namespace_ancestors_any(
        &self,
        class_context: &str,
        name: &str,
    ) -> Option<String> {
        if let Some(ns) = self
            .registry
            .resolve_nested_namespace_through_ancestors(class_context, name)
        {
            return Some(ns);
        }
        if self.external_rbs.is_some() {
            return self.resolve_nested_namespace_cross_registry(class_context, name);
        }
        None
    }

    fn resolve_nested_namespace_cross_registry(
        &self,
        class_name: &str,
        name: &str,
    ) -> Option<String> {
        let mut seen: Vec<String> = Vec::new();
        self.resolve_nested_namespace_cross_registry_inner(class_name, name, &mut seen)
    }

    fn resolve_nested_namespace_cross_registry_inner(
        &self,
        class_name: &str,
        name: &str,
        seen: &mut Vec<String>,
    ) -> Option<String> {
        if seen.iter().any(|s| s == class_name) {
            return None;
        }
        seen.push(class_name.to_string());
        let data = self.class_data_cross_registry(class_name)?;
        let nested = crate::sym::join_scope(class_name, name);
        if self.class_exists_cross_registry(&nested) {
            return Some(nested);
        }
        for mixin in data.mixins.iter().rev() {
            if matches!(mixin.kind, MixinKind::Include | MixinKind::Prepend) {
                let resolved = self.resolve_scoped_class_ref_cross_registry(
                    class_name,
                    mixin.module_name.as_ref(),
                );
                if let Some(found) =
                    self.resolve_nested_namespace_cross_registry_inner(&resolved, name, seen)
                {
                    return Some(found);
                }
            }
        }
        if let Some(superclass) = &data.superclass {
            let resolved = self.resolve_superclass_ref_cross_registry(class_name, superclass);
            if let Some(found) =
                self.resolve_nested_namespace_cross_registry_inner(&resolved, name, seen)
            {
                return Some(found);
            }
        }
        None
    }

    fn class_data_cross_registry(&self, class_name: &str) -> Option<&ClassData> {
        self.registry
            .class_data_for(class_name)
            .or_else(|| self.external_rbs.and_then(|e| e.class_data_for(class_name)))
    }

    fn class_exists_cross_registry(&self, class_name: &str) -> bool {
        self.registry.has_class(class_name)
            || self.external_rbs.is_some_and(|e| e.has_class(class_name))
    }

    fn resolve_scoped_class_ref_cross_registry(&self, scope_class: &str, raw_name: &str) -> String {
        let mut scope: &str = scope_class;
        loop {
            if !scope.is_empty() {
                let candidate = crate::sym::join_scope(scope, raw_name);
                if candidate != scope_class && self.class_exists_cross_registry(&candidate) {
                    return candidate;
                }
            }
            if scope.is_empty() {
                break;
            }
            match scope.rfind_scope_sep() {
                Some(idx) => scope = &scope[..idx],
                None => scope = "",
            }
        }
        if raw_name != scope_class && self.class_exists_cross_registry(raw_name) {
            return raw_name.to_string();
        }
        if let Some(stripped) = raw_name.strip_prefix("::")
            && stripped != scope_class
            && self.class_exists_cross_registry(stripped)
        {
            return stripped.to_string();
        }
        raw_name.to_string()
    }

    fn resolve_superclass_ref_cross_registry(&self, scope_class: &str, raw_name: &str) -> String {
        if self
            .class_data_cross_registry(scope_class)
            .is_some_and(|data| data.superclass_is_absolute)
        {
            if self.registry.class_data_for(scope_class).is_some() {
                self.registry.resolve_superclass_ref(scope_class, raw_name)
            } else {
                raw_name.trim_scope_prefix().to_string()
            }
        } else {
            self.resolve_scoped_class_ref_cross_registry(scope_class, raw_name)
        }
    }

    pub(in crate::inference) fn set_constant_value(
        &mut self,
        class_name: &str,
        const_name: &str,
        ty: Type,
        loc: Option<SourceLocation>,
        alias: ConstantAlias,
    ) {
        self.insert_class_body_constant(class_name, const_name, ty.clone());
        self.registry.set_constant_entry(
            class_name,
            const_name,
            ty,
            loc,
            self.file_path.as_deref(),
            alias,
        );
    }

    pub(in crate::inference) fn set_constant_path_value(
        &mut self,
        class_name: &str,
        path: &str,
        ty: Type,
        loc: Option<SourceLocation>,
        alias: ConstantAlias,
    ) {
        let absolute = path.starts_with("::");
        let normalized = path.trim_scope_prefix();
        // A dynamic owner (`holder::Item = 1`) has no static namespace to record into.
        if !absolute && (normalized == "Unknown" || normalized.starts_with("Unknown::")) {
            return;
        }
        let (owner, const_name) = normalized
            .rsplit_once("::")
            .map(|(owner, const_name)| {
                let owner = if owner.is_empty() { "Object" } else { owner };
                (owner.to_string(), const_name.to_string())
            })
            .unwrap_or_else(|| (class_name.to_string(), normalized.to_string()));
        // `Holder = lookup(...)` then `Holder::Item = 1`: the owner is an object, not a
        // namespace, so there is nothing static to declare.
        if !absolute && self.constant_path_owner_is_value(class_name, &owner) {
            return;
        }
        let owner = self.resolve_constant_assignment_owner(class_name, &owner, absolute);
        let full_name = if owner == "Object" {
            const_name.clone()
        } else {
            crate::sym::join_scope(&owner, &const_name)
        };
        self.constants.insert(full_name, ty.clone());
        if owner == "Object" {
            self.constants.insert(const_name.clone(), ty.clone());
        }
        self.registry.set_constant_entry(
            &owner,
            &const_name,
            ty,
            loc,
            self.file_path.as_deref(),
            alias,
        );
    }

    /// Whether `owner` or one of its outer names is a constant that holds a value rather than
    /// a class or module (`Holder::Item` under `Holder = lookup(...)`).
    fn constant_path_owner_is_value(&mut self, class_name: &str, owner: &str) -> bool {
        let mut end = 0;
        while let Some(offset) = owner[end..].find("::") {
            end += offset;
            if self.constant_holds_value(class_name, &owner[..end]) {
                return true;
            }
            end += 2;
        }
        self.constant_holds_value(class_name, owner)
    }

    fn constant_holds_value(&mut self, class_name: &str, name: &str) -> bool {
        for candidate in Self::scoped_constant_candidates(name, class_name) {
            self.ensure_class_available(&candidate);
            if Self::is_real_class_data(&self.registry, &candidate) {
                return false;
            }
            if let Some(ty) = self.constants.get(candidate.as_str()) {
                return !matches!(ty, Type::Singleton(_));
            }
        }
        false
    }

    pub(in crate::inference) fn resolve_constant_assignment_owner(
        &mut self,
        class_name: &str,
        owner: &str,
        absolute: bool,
    ) -> String {
        if absolute {
            return if owner.is_empty() {
                "Object".to_string()
            } else {
                owner.to_string()
            };
        }

        for candidate in Self::scoped_constant_candidates(owner, class_name) {
            self.ensure_class_available(&candidate);
            if Self::is_real_class_data(&self.registry, &candidate) {
                return candidate;
            }
        }

        self.resolve_constant_alias_target(owner, class_name)
            .unwrap_or_else(|| owner.to_string())
    }

    pub(in crate::inference) fn resolve_constant_type_in_scope(
        &mut self,
        path: &str,
        class_context: &str,
    ) -> Type {
        let bare = path.strip_prefix("::").unwrap_or(path);
        // Computed once and reused below instead of re-scanning `bare` for "::" twice.
        let bare_has_double_colon = bare.contains("::");
        let has_root_prefix = bare.len() != path.len();
        // A constant of the class or an enclosing namespace hides the global of the same name.
        let lexically_defined = !has_root_prefix
            && !bare_has_double_colon
            && std::iter::successors(Some(class_context), |scope| {
                scope.rsplit_once("::").map(|(outer, _)| outer)
            })
            .filter(|scope| *scope != "Object")
            .any(|scope| self.registry.lookup_constant_type(scope, bare).is_some());

        match bare {
            _ if lexically_defined => {}
            "ARGV" => return Type::Array(Some(Box::new(Type::String))),
            "ARGF" => return Type::Class(Sym::new("RBS::Unnamed::ARGFClass")),
            "DATA" => return Type::Class(Sym::new("IO")),
            "GC" => return Type::Singleton(Sym::new("GC")),
            "STDIN" | "STDOUT" | "STDERR" => return Type::Class(Sym::new("IO")),
            "__ENCODING__" => return Type::Class(Sym::new("Encoding")),
            "__FILE__" => return Type::String,
            "__LINE__" => return Type::Integer,
            "RUBY_VERSION"
            | "RUBY_PLATFORM"
            | "RUBY_ENGINE"
            | "RUBY_RELEASE_DATE"
            | "RUBY_DESCRIPTION"
            | "RUBY_COPYRIGHT"
            | "RUBY_REVISION"
            | "RUBY_ENGINE_VERSION" => return Type::String,
            "RUBY_PATCHLEVEL" => return Type::Integer,
            "ENV" => return Type::Class(Sym::new("RBS::Unnamed::ENVClass")),
            _ => {}
        }

        // Direct hit on the fully-qualified key (e.g. caller already gave us `Foo::CONST`).
        // Only consult the flat cache for paths that contain `::` — a bare name must go through lexical scope walking below, otherwise an inner-scope reference would short-circuit to the top-level bare entry stored only for true top-level constants.
        if (has_root_prefix || bare_has_double_colon)
            && let Some(ty) = self.constants.get(path).cloned()
        {
            return ty;
        }

        if path.starts_with("::") {
            if let Some((owner, const_name)) = bare.rsplit_once("::") {
                self.ensure_class_available(owner);
                if let Some(ty) = self
                    .registry
                    .lookup_constant_through_ancestors(owner, const_name)
                {
                    return ty;
                }
            } else {
                if let Some(ty) = self
                    .registry
                    .lookup_constant_through_ancestors("Object", bare)
                {
                    return ty;
                }
                if let Some(ty) = self.constants.get(bare).cloned() {
                    return ty;
                }
            }
            self.ensure_class_available(bare);
            if Self::is_real_class_data(&self.registry, bare) {
                return Type::Singleton(Sym::new(bare));
            }
            return Type::Untyped;
        }

        if bare_has_double_colon {
            let (prefix, last) = bare.rsplit_once("::").expect("bare contains '::'");
            let prefix_path = if path.starts_with("::") {
                format!("::{prefix}")
            } else {
                prefix.to_string()
            };
            match self.resolve_namespace_path(&prefix_path, class_context) {
                Ok(Some(ns)) => {
                    self.ensure_class_available(&ns);
                    if let Some(ty) = self.registry.lookup_constant_through_ancestors(&ns, last) {
                        return ty;
                    }
                    let nested = if ns == "Object" {
                        last.to_string()
                    } else {
                        crate::sym::join_scope(&ns, last)
                    };
                    self.ensure_class_available(&nested);
                    if Self::is_real_class_data(&self.registry, &nested)
                        || self.is_other_source_namespace(&nested)
                    {
                        return Type::Singleton(Sym::new(nested));
                    }
                    if let Some(found) = self.resolve_nested_namespace_ancestors_any(&ns, last) {
                        return Type::Singleton(Sym::new(found));
                    }
                    return Type::Untyped;
                }
                Ok(None) => return Type::Untyped,
                Err(()) => {}
            }
            let candidates = self.scoped_constant_candidates_in_context(prefix, class_context);
            for candidate in &candidates {
                self.ensure_class_available(candidate);
                if let Some(ty) = self
                    .registry
                    .lookup_constant_through_ancestors(candidate, last)
                {
                    return ty;
                }
            }
            if let Some((head, rest)) = bare.split_once("::")
                && !class_context.is_empty()
                && let Some(ns) = self.resolve_nested_namespace_ancestors_any(class_context, head)
            {
                let absolute = format!("::{ns}::{rest}");
                let ty = self.resolve_constant_type_in_scope(&absolute, class_context);
                if !matches!(ty, Type::Untyped) {
                    return ty;
                }
            }
            // Top-level fallback: `prefix` may itself resolve at top level.
            self.ensure_class_available(prefix);
            if let Some(ty) = self
                .registry
                .lookup_constant_through_ancestors(prefix, last)
            {
                return ty;
            }
            // Constant-alias fallback: `A = B` makes `A::CONST` mean `B::CONST`.
            // If the prefix is stored as a singleton/class type alias in the flat cache, retry the lookup against that target.
            if let Some(target) = self.resolve_constant_alias_target(prefix, class_context) {
                self.ensure_class_available(&target);
                if let Some(ty) = self
                    .registry
                    .lookup_constant_through_ancestors(&target, last)
                {
                    return ty;
                }
                let aliased = crate::sym::join_scope(&target, last);
                self.ensure_class_available(&aliased);
                if Self::is_real_class_data(&self.registry, &aliased) {
                    return Type::Singleton(Sym::new(aliased));
                }
            }
            // Fallback: maybe the full path names a class.
            for candidate in candidates.iter().map(|p| crate::sym::join_scope(p, last)) {
                self.ensure_class_available(&candidate);
                if Self::is_real_class_data(&self.registry, &candidate)
                    || self.is_other_source_namespace(&candidate)
                {
                    return Type::Singleton(Sym::new(candidate));
                }
            }
            return Type::Untyped;
        }

        // Bare name resolution follows Ruby's two-phase rule: Phase 1: walk lexical scopes (innermost → outermost), looking up the constant directly on each scope.
        // NO ancestor walk here — otherwise an outer-namespace constant could be shadowed by the innermost class's superclass.
        if let Some(owner) = &self.looking_up_singleton_constants_of
            && let Some(ty) = self
                .singleton_constants
                .get(&(owner.clone(), bare.to_string()))
        {
            return ty.clone();
        }

        let candidates = self.scoped_constant_candidates_in_context(bare, class_context);

        for candidate in &candidates {
            if let Some((owner, const_name)) = candidate.rsplit_once("::") {
                if owner != "Object" {
                    self.ensure_class_available(owner);
                }
                if let Some(ty) = self.registry.lookup_constant_type(owner, const_name) {
                    return ty;
                }
            }
        }

        if !class_context.is_empty() {
            if class_context != "Object" {
                self.ensure_class_available(class_context);
            }
            if let Some(ty) = self
                .registry
                .lookup_constant_through_ancestors(class_context, bare)
            {
                return ty;
            }
        }

        let extra_parents = self.lexical_parent_stack.clone();
        for parent in extra_parents.iter().rev() {
            if parent != "Object" {
                self.ensure_class_available(parent);
            }
            if let Some(ty) = self
                .registry
                .lookup_constant_through_ancestors(parent, bare)
            {
                return ty;
            }
        }

        // Phase 3: top-level (`Object`) ancestor chain. Top-level user constants are stored on `Object`, and `Object`'s ancestors include `Kernel` etc.
        // so include-into-Kernel constants are still reachable.
        if !self.lexical_scope_excludes_object(class_context) {
            if let Some(ty) = self
                .registry
                .lookup_constant_through_ancestors("Object", bare)
            {
                return ty;
            }
            if let Some(ty) = self.constants.get(bare).cloned() {
                return ty;
            }
        }

        // Class-name fallback: if a bare name matches an actual class / module declaration (e.g. `Foo` referring to `class Foo`), return it as a singleton type.
        for candidate in &candidates {
            if candidate != "Object" {
                self.ensure_class_available(candidate);
            }
            if Self::is_real_class_data(&self.registry, candidate)
                || self.is_other_source_namespace(candidate)
            {
                return Type::Singleton(Sym::new(candidate));
            }
        }

        if !class_context.is_empty()
            && let Some(fqn) = self.resolve_nested_namespace_ancestors_any(class_context, bare)
        {
            return Type::Singleton(Sym::new(fqn));
        }

        Type::Untyped
    }

    fn constant_definition_target_for_path(
        &mut self,
        path: &str,
        class_context: &str,
        ty: &Type,
    ) -> Option<DefinitionLookupTarget> {
        let bare = path.strip_prefix("::").unwrap_or(path);
        if bare.is_empty() || bare == "Unknown" {
            return None;
        }

        if path.starts_with("::") {
            return self.absolute_constant_definition_target(bare, ty);
        }

        if let Some((prefix, const_name)) = bare.rsplit_once("::") {
            let candidates = Self::scoped_constant_candidates(prefix, class_context);
            for owner in &candidates {
                self.ensure_class_available(owner);
                if self
                    .registry
                    .lookup_constant_definition_location_through_ancestors(owner, const_name)
                    .is_some()
                {
                    return Some(DefinitionLookupTarget::Constant {
                        owner: owner.clone(),
                        name: const_name.to_string(),
                    });
                }
            }

            if let Some((head, rest)) = bare.split_once("::")
                && !class_context.is_empty()
                && let Some(ns) = self.resolve_nested_namespace_ancestors_any(class_context, head)
            {
                let absolute = format!("::{ns}::{rest}");
                let ty = self.resolve_constant_type_in_scope(&absolute, class_context);
                if let Some(target) =
                    self.constant_definition_target_for_path(&absolute, class_context, &ty)
                {
                    return Some(target);
                }
            }

            self.ensure_class_available(prefix);
            if self
                .registry
                .lookup_constant_definition_location_through_ancestors(prefix, const_name)
                .is_some()
            {
                return Some(DefinitionLookupTarget::Constant {
                    owner: prefix.to_string(),
                    name: const_name.to_string(),
                });
            }

            if let Some(target) = self.resolve_constant_alias_target(prefix, class_context) {
                self.ensure_class_available(&target);
                if self
                    .registry
                    .lookup_constant_definition_location_through_ancestors(&target, const_name)
                    .is_some()
                {
                    return Some(DefinitionLookupTarget::Constant {
                        owner: target,
                        name: const_name.to_string(),
                    });
                }
            }

            for owner in candidates {
                let class_name = crate::sym::join_scope(&owner, const_name);
                self.ensure_class_available(&class_name);
                if Self::is_real_class_data(&self.registry, &class_name) {
                    return Some(DefinitionLookupTarget::TypeDefinition(Type::Singleton(
                        Sym::new(class_name),
                    )));
                }
            }

            if matches!(ty, Type::Singleton(_)) {
                return Some(DefinitionLookupTarget::TypeDefinition(ty.clone()));
            }
            return None;
        }

        let candidates = Self::scoped_constant_candidates(bare, class_context);
        for candidate in &candidates {
            if let Some((owner, const_name)) = candidate.rsplit_once("::") {
                self.ensure_class_available(owner);
                if self
                    .registry
                    .lookup_constant_definition_location(owner, const_name)
                    .is_some()
                {
                    return Some(DefinitionLookupTarget::Constant {
                        owner: owner.to_string(),
                        name: const_name.to_string(),
                    });
                }
            }
        }

        if !class_context.is_empty() {
            self.ensure_class_available(class_context);
            if self
                .registry
                .lookup_constant_definition_location_through_ancestors(class_context, bare)
                .is_some()
            {
                return Some(DefinitionLookupTarget::Constant {
                    owner: class_context.to_string(),
                    name: bare.to_string(),
                });
            }
        }

        if !self.lexical_scope_excludes_object(class_context)
            && self
                .registry
                .lookup_constant_definition_location_through_ancestors("Object", bare)
                .is_some()
        {
            return Some(DefinitionLookupTarget::Constant {
                owner: "Object".to_string(),
                name: bare.to_string(),
            });
        }

        for candidate in &candidates {
            self.ensure_class_available(candidate);
            if Self::is_real_class_data(&self.registry, candidate) {
                return Some(DefinitionLookupTarget::TypeDefinition(Type::Singleton(
                    Sym::new(candidate),
                )));
            }
        }

        if matches!(ty, Type::Singleton(_)) {
            Some(DefinitionLookupTarget::TypeDefinition(ty.clone()))
        } else {
            None
        }
    }

    fn absolute_constant_definition_target(
        &mut self,
        bare: &str,
        ty: &Type,
    ) -> Option<DefinitionLookupTarget> {
        if let Some((owner, const_name)) = bare.rsplit_once("::") {
            self.ensure_class_available(owner);
            if self
                .registry
                .lookup_constant_definition_location_through_ancestors(owner, const_name)
                .is_some()
            {
                return Some(DefinitionLookupTarget::Constant {
                    owner: owner.to_string(),
                    name: const_name.to_string(),
                });
            }
        } else if self
            .registry
            .lookup_constant_definition_location_through_ancestors("Object", bare)
            .is_some()
        {
            return Some(DefinitionLookupTarget::Constant {
                owner: "Object".to_string(),
                name: bare.to_string(),
            });
        }

        self.ensure_class_available(bare);
        if Self::is_real_class_data(&self.registry, bare) {
            return Some(DefinitionLookupTarget::TypeDefinition(Type::Singleton(
                Sym::new(bare),
            )));
        }
        if matches!(ty, Type::Singleton(_)) {
            Some(DefinitionLookupTarget::TypeDefinition(ty.clone()))
        } else {
            None
        }
    }

    pub(in crate::inference) fn push_constant_definition_snapshot(
        &mut self,
        start: usize,
        end: usize,
        path: &str,
        class_context: &str,
        ty: &Type,
    ) {
        if !self.record_hover_snapshots {
            return;
        }
        self.pending_constant_definition_snapshots
            .push(PendingConstantDefinitionSnapshot {
                start,
                end,
                path: path.to_string(),
                class_context: class_context.to_string(),
                ty: ty.clone(),
            });
    }

    pub(crate) fn resolve_pending_constant_definition_snapshots(&mut self) {
        if self.pending_constant_definition_snapshots.is_empty() {
            return;
        }

        // Definition lookup may load lazy RBS classes. Keep that enrichment out of semantic facts.
        let lookup_registry = self.registry.clone();
        let semantic_registry = std::mem::replace(&mut self.registry, lookup_registry);
        let merged_stdlib_classes = self.merged_stdlib_classes.clone();
        let merged_external_classes = self.merged_external_classes.clone();
        let pending = std::mem::take(&mut self.pending_constant_definition_snapshots);
        for request in pending {
            if let Some(target) = self.constant_definition_target_for_path(
                &request.path,
                &request.class_context,
                &request.ty,
            ) {
                self.push_definition_snapshot(DefinitionSnapshot {
                    start: request.start,
                    end: request.end,
                    target,
                });
            }
        }
        self.registry = semantic_registry;
        self.merged_stdlib_classes = merged_stdlib_classes;
        self.merged_external_classes = merged_external_classes;
    }

    pub(in crate::inference) fn push_constant_path_definition_snapshots(
        &mut self,
        node: &Node<'_>,
        path: &str,
        class_context: &str,
        ty: &Type,
        parse_result: &ParseResult<'_>,
    ) {
        if !self.record_hover_snapshots {
            return;
        }

        match node {
            Node::ConstantReadNode { .. } => {
                let loc = node.location();
                self.push_constant_definition_snapshot(
                    loc.start_offset(),
                    loc.end_offset(),
                    path,
                    class_context,
                    ty,
                );
            }
            Node::ConstantPathNode { .. } => {
                let path_node = node
                    .as_constant_path_node()
                    .expect("must be ConstantPathNode");
                if let Some(parent) = path_node.parent() {
                    let parent_path = self.resolve_constant_path(&parent, parse_result);
                    if parent_path != "Unknown" {
                        let parent_ty =
                            self.resolve_constant_type_in_scope(&parent_path, class_context);
                        self.push_constant_path_definition_snapshots(
                            &parent,
                            &parent_path,
                            class_context,
                            &parent_ty,
                            parse_result,
                        );
                    }
                }
                let name_loc = path_node.name_loc();
                self.push_constant_definition_snapshot(
                    name_loc.start_offset(),
                    name_loc.end_offset(),
                    path,
                    class_context,
                    ty,
                );
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn push_constant_path_hover_snapshots(
        &mut self,
        node: &Node<'_>,
        path: &str,
        class_context: &str,
        ty: &Type,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) {
        if !self.record_hover_snapshots && self.coverage_recorder.is_none() {
            return;
        }

        match node {
            Node::ConstantReadNode { .. } => {
                let loc = node.location();
                self.push_hover_snapshot(HoverSnapshot {
                    start: loc.start_offset(),
                    end: loc.end_offset(),
                    name: path.to_string(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_context.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
            }
            Node::ConstantPathNode { .. } => {
                let path_node = node
                    .as_constant_path_node()
                    .expect("must be ConstantPathNode");
                if let Some(parent) = path_node.parent() {
                    match &parent {
                        Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                            let parent_path = self
                                .resolve_self_class_const_path(&parent, class_context, scope)
                                .unwrap_or_else(|| {
                                    self.resolve_constant_path(&parent, parse_result)
                                });
                            if parent_path != "Unknown" && !parent_path.starts_with("Unknown::") {
                                let parent_ty = self
                                    .resolve_constant_type_in_scope(&parent_path, class_context);
                                self.push_constant_path_hover_snapshots(
                                    &parent,
                                    &parent_path,
                                    class_context,
                                    &parent_ty,
                                    parse_result,
                                    scope,
                                );
                            }
                        }
                        _ => {
                            let _ =
                                self.infer_node_type(class_context, &parent, parse_result, scope);
                        }
                    }
                }

                if path == "Unknown" || path.starts_with("Unknown::") {
                    return;
                }
                let name_loc = path_node.name_loc();
                self.push_hover_snapshot(HoverSnapshot {
                    start: name_loc.start_offset(),
                    end: name_loc.end_offset(),
                    name: path.to_string(),
                    target: HoverTarget::Value(ty.clone()),
                    class_context: class_context.to_string(),
                    method_context: scope.method_name.clone(),
                    method_context_singleton_dispatch: scope.method_context_singleton_dispatch,
                });
            }
            _ => {}
        }
    }

    pub(in crate::inference) fn is_real_class_data(
        registry: &TypeRegistry,
        class_name: &str,
    ) -> bool {
        registry.class_data_for(class_name).is_some()
    }

    /// Whether a call on `class_name`, which another file declares and this file does not,
    /// reaches only a core method here.
    pub(in crate::inference) fn other_file_class_method_waits(
        &self,
        class_name: &str,
        method_name: &str,
        is_singleton: bool,
    ) -> bool {
        // Only a class method in a method body waits, where a replay can type the calls on the
        // reference: `new` builds an instance wherever `initialize` is, and identity methods
        // answer with the receiver.
        if !is_singleton
            || self.active_method_body.is_none()
            || matches!(
                method_name,
                "new" | "allocate" | "freeze" | "dup" | "clone" | "itself" | "tap" | "then"
            )
            || self
                .registry
                .class_data_for(class_name)
                .is_some_and(|data| data.user_defined)
            || !self.is_other_source_namespace(class_name)
        {
            return false;
        }
        self.registry
            .resolve_method_call_owners(class_name, method_name, is_singleton)
            .first()
            .is_some_and(|(owner, owner_is_singleton)| {
                // Only methods every class gets wait; an ancestor the class's own RBS
                // declares (`extend Enumerable`) answers.
                Self::every_class_has_owner(owner.as_str())
                    && self
                        .registry
                        .lookup_method_def(owner, method_name, *owner_is_singleton)
                        .is_some_and(|method| method.origin.is_rbs_file_source())
            })
    }

    pub(in crate::inference) fn every_class_has_owner(owner: &str) -> bool {
        matches!(
            owner,
            "Module" | "Class" | "Object" | "Kernel" | "BasicObject"
        )
    }

    /// Another source declares this nested class or module. Its body is merged only later,
    /// so the name is all this file knows.
    pub(in crate::inference) fn is_other_source_namespace(&self, name: &str) -> bool {
        self.registry.source_declares_namespace(name)
            || self
                .external_rbs
                .is_some_and(|external| external.source_declares_namespace(name))
    }

    pub(in crate::inference) fn scoped_constant_candidates(
        bare: &str,
        class_context: &str,
    ) -> Vec<String> {
        Self::scoped_constant_candidates_with_parents(bare, class_context, &[], &[])
    }

    pub(in crate::inference) fn scoped_constant_candidates_in_context(
        &self,
        bare: &str,
        class_context: &str,
    ) -> Vec<String> {
        Self::scoped_constant_candidates_with_parents(
            bare,
            class_context,
            &self.lexical_parent_stack,
            &self.lexical_skipped_scopes,
        )
    }

    fn scoped_constant_candidates_with_parents(
        bare: &str,
        class_context: &str,
        extra_parents: &[String],
        skipped_scopes: &[String],
    ) -> Vec<String> {
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |s: String| {
            if seen.insert(s.clone()) {
                candidates.push(s);
            }
        };
        let mut walk = |ctx: &str| {
            let mut scope = Some(ctx);
            while let Some(s) = scope {
                if !s.is_empty() && (s == ctx || !skipped_scopes.iter().any(|skip| skip == s)) {
                    push(crate::sym::join_scope(s, bare));
                }
                scope = s.rsplit_once("::").map(|(parent, _)| parent);
            }
        };
        if !class_context.is_empty() {
            walk(class_context);
        }
        for parent in extra_parents.iter().rev() {
            walk(parent);
        }
        push(bare.to_string());
        candidates
    }

    pub(in crate::inference) fn nesting_owner<'s>(&'s self, class_name: &'s str) -> &'s str {
        self.current_cref.as_deref().unwrap_or(class_name)
    }

    pub(in crate::inference) fn canonicalize_namespace(
        &mut self,
        raw: &str,
        class_context: &str,
    ) -> Option<String> {
        self.resolve_namespace_path(raw, class_context)
            .ok()
            .flatten()
    }

    /// Follow a constant alias (`AliasM = M`) but keep source spelling for a
    /// nested class of the current scope (`include Inner` stays `Inner`).
    pub(in crate::inference) fn follow_namespace_alias(
        &mut self,
        raw: &str,
        class_context: &str,
    ) -> Option<String> {
        let resolved = self.canonicalize_namespace(raw, class_context)?;
        let trimmed = raw.trim_scope_prefix();
        if resolved == trimmed {
            return None;
        }
        let current_nested = if class_context.is_empty() || class_context == "Object" {
            trimmed.to_string()
        } else {
            crate::sym::join_scope(class_context, trimmed)
        };
        if resolved == current_nested {
            None
        } else {
            Some(resolved)
        }
    }

    /// Walk `A::B::C` left-to-right, following constant aliases. `Ok(None)` means a
    /// component is a value (not a namespace). `Err(())` means the path is missing.
    fn resolve_namespace_path(
        &mut self,
        path: &str,
        class_context: &str,
    ) -> Result<Option<String>, ()> {
        let absolute = path.starts_with("::");
        let bare = path.trim_scope_prefix();
        if bare.is_empty() || bare == "Unknown" {
            return Err(());
        }
        let mut parts = bare.split("::").filter(|part| !part.is_empty());
        let Some(head) = parts.next() else {
            return Err(());
        };
        let head_context = if absolute { "Object" } else { class_context };
        let mut current = match self.namespace_from_constant_type(head, head_context) {
            NamespaceLookup::Namespace(name) => name,
            NamespaceLookup::Value => return Ok(None),
            NamespaceLookup::Missing => return Err(()),
        };
        for part in parts {
            match self.namespace_child(&current, part) {
                NamespaceLookup::Namespace(name) => current = name,
                NamespaceLookup::Value => return Ok(None),
                NamespaceLookup::Missing => return Err(()),
            }
        }
        Ok(Some(current))
    }

    fn namespace_from_constant_type(&mut self, name: &str, class_context: &str) -> NamespaceLookup {
        match self.resolve_constant_type_in_scope(name, class_context) {
            Type::Singleton(target) | Type::Class(target) => {
                NamespaceLookup::Namespace(target.to_string())
            }
            Type::Untyped => {
                if name != "Object" {
                    self.ensure_class_available(name);
                }
                if Self::is_real_class_data(&self.registry, name) {
                    NamespaceLookup::Namespace(name.to_string())
                } else {
                    NamespaceLookup::Missing
                }
            }
            _ => NamespaceLookup::Value,
        }
    }

    fn namespace_child(&mut self, parent: &str, name: &str) -> NamespaceLookup {
        let nested = Self::qualified_constant_name(parent, name);
        self.ensure_class_available(&nested);
        if Self::is_real_class_data(&self.registry, &nested) {
            return NamespaceLookup::Namespace(nested);
        }
        if let Some(ty) = self
            .registry
            .lookup_constant_through_ancestors(parent, name)
        {
            return match ty {
                Type::Singleton(target) | Type::Class(target) => {
                    NamespaceLookup::Namespace(target.to_string())
                }
                _ => NamespaceLookup::Value,
            };
        }
        if let Some(ns) = self.resolve_nested_namespace_ancestors_any(parent, name) {
            return NamespaceLookup::Namespace(ns);
        }
        NamespaceLookup::Missing
    }

    pub(in crate::inference) fn forward_namespace_alias_type(
        &self,
        assigned_name: &str,
        value_node: &Node<'_>,
        parse_result: &ParseResult<'_>,
        inferred: Type,
    ) -> Type {
        if !matches!(inferred, Type::Untyped) {
            return inferred;
        }
        if !matches!(
            value_node,
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
        ) {
            return inferred;
        }
        let raw = self.resolve_constant_path(value_node, parse_result);
        let trimmed = raw.trim_scope_prefix();
        if trimmed.is_empty() || trimmed == "Unknown" || trimmed == assigned_name {
            return inferred;
        }
        Type::Singleton(Sym::new(trimmed))
    }

    /// `X = Foo` binds the class object itself, so RBS output declares `X` as an alias.
    pub(in crate::inference) fn constant_write_alias(
        &mut self,
        class_context: &str,
        value_node: &Node<'_>,
        value_type: &Type,
        parse_result: &ParseResult<'_>,
    ) -> ConstantAlias {
        let Type::Singleton(target) = value_type else {
            return ConstantAlias::None;
        };
        // `self` in a class body names the class being defined.
        let names_self =
            matches!(value_node, Node::SelfNode { .. }) && target.as_str() == class_context;
        if !names_self {
            if !matches!(
                value_node,
                Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
            ) {
                return ConstantAlias::None;
            }
            let raw = self.resolve_constant_path(value_node, parse_result);
            if !self.constant_reference_names_namespace(&raw, class_context) {
                return ConstantAlias::None;
            }
        }
        self.ensure_class_available(target.as_str());
        match self.class_data_cross_registry(target.as_str()) {
            Some(data) => ConstantAlias::NamespaceOf(NamespaceAliasKind::of(data.is_module)),
            None => ConstantAlias::Namespace,
        }
    }

    /// A singleton-typed value constant (`Y = Class.new(base)`) is not itself a class,
    /// so only references to a class definition or to another alias qualify.
    fn constant_reference_names_namespace(&mut self, raw: &str, class_context: &str) -> bool {
        let absolute = raw.starts_with("::");
        let bare = raw.trim_scope_prefix();
        let candidates = match bare.rsplit_once("::") {
            Some((parent, name)) => {
                let parent = if absolute {
                    format!("::{parent}")
                } else {
                    parent.to_string()
                };
                let Some(parent) = self.canonicalize_namespace(&parent, class_context) else {
                    return false;
                };
                vec![Self::qualified_constant_name(&parent, name)]
            }
            None if absolute => vec![bare.to_string()],
            None => self.scoped_constant_candidates_in_context(bare, class_context),
        };
        for candidate in candidates {
            if self.class_exists_cross_registry(&candidate) {
                return true;
            }
            let (owner, name) = Self::constant_owner_and_name(&candidate);
            let is_alias = self
                .registry
                .constant_is_namespace_alias(&owner, &name)
                .or_else(|| {
                    self.external_rbs
                        .and_then(|external| external.constant_is_namespace_alias(&owner, &name))
                });
            if let Some(is_alias) = is_alias {
                return is_alias;
            }
        }
        // Unresolved here: a forward reference to a namespace defined later.
        true
    }

    pub(in crate::inference) fn resolve_global_alias<'s>(&'s self, name: &'s str) -> &'s str {
        let mut current = name;
        let mut seen = HashSet::new();
        while let Some(next) = self.global_variable_aliases.get(current) {
            if !seen.insert(current) {
                break;
            }
            current = next.as_str();
        }
        current
    }

    pub(in crate::inference) fn collect_global_variable_alias(
        &mut self,
        new_name: &str,
        old_name: &str,
    ) {
        let canonical = self.resolve_global_alias(old_name).to_string();
        if new_name != canonical {
            self.global_variable_aliases
                .insert(new_name.to_string(), canonical);
        }
    }

    pub(in crate::inference) fn self_qualified_definition_path(
        node: &Node<'_>,
    ) -> Option<Vec<String>> {
        let path = node.as_constant_path_node()?;
        let child = path
            .name()
            .map(|name| String::from_utf8_lossy(name.as_slice()).to_string())?;
        match path.parent()? {
            Node::SelfNode { .. } => Some(vec![child]),
            parent @ Node::ConstantPathNode { .. } => {
                let mut names = Self::self_qualified_definition_path(&parent)?;
                names.push(child);
                Some(names)
            }
            _ => None,
        }
    }

    pub(in crate::inference) fn sync_alias_views(
        &self,
        scope: &mut Scope,
        target: &AliasTarget,
        ty: &Type,
    ) {
        let aliases: Vec<String> = scope
            .aliases
            .keys()
            .filter(|name| scope.resolve_alias_target(name) == *target)
            .cloned()
            .collect();
        for name in aliases {
            scope.locals.insert(&name, ty.clone());
            scope.invalidate_exclusive_local_alts(&name);
        }
    }

    pub(in crate::inference) fn resolve_self_class_const_path(
        &self,
        node: &Node<'_>,
        class_name: &str,
        scope: &Scope,
    ) -> Option<String> {
        let path_node = node.as_constant_path_node()?;
        let name_buf = path_node.name()?;
        let child_name = String::from_utf8_lossy(name_buf.as_slice()).to_string();
        let parent = path_node.parent()?;
        let rewritten_parent = match &parent {
            Node::SelfNode { .. } => {
                if scope.method_name.is_some() && !scope.singleton_dispatch {
                    return None;
                }
                class_name.to_string()
            }
            Node::CallNode { .. } => {
                let call = parent.as_call_node()?;
                if String::from_utf8_lossy(call.name().as_slice()) != "class" {
                    return None;
                }
                let receiver = call.receiver()?;
                if !matches!(receiver, Node::SelfNode { .. }) {
                    return None;
                }
                // Inside a singleton method `self.class` is the metaclass — we deliberately don't handle that here because it would collide with `Type::Singleton` semantics.
                if scope.singleton_dispatch {
                    return None;
                }
                class_name.to_string()
            }
            Node::ConstantPathNode { .. } => {
                self.resolve_self_class_const_path(&parent, class_name, scope)?
            }
            _ => return None,
        };
        Some(crate::sym::join_scope(&rewritten_parent, &child_name))
    }

    pub(crate) fn resolve_constant_path(
        &self,
        node: &Node<'_>,
        _parse_result: &ParseResult<'_>,
    ) -> String {
        match node {
            Node::ConstantReadNode { .. } => {
                let const_node = node
                    .as_constant_read_node()
                    .expect("must be ConstantReadNode");
                String::from_utf8_lossy(const_node.name().as_slice()).to_string()
            }
            Node::ConstantPathNode { .. } => {
                let path_node = node
                    .as_constant_path_node()
                    .expect("must be ConstantPathNode");
                let child_name = path_node
                    .name()
                    .map(|name| String::from_utf8_lossy(name.as_slice()).to_string());
                if let Some(parent) = path_node.parent() {
                    let parent_name = self.resolve_constant_path(&parent, _parse_result);
                    if let Some(child_name) = child_name {
                        crate::sym::join_scope(&parent_name, &child_name)
                    } else {
                        format!("{parent_name}::")
                    }
                } else if let Some(child_name) = child_name {
                    format!("::{child_name}")
                } else {
                    "::".to_string()
                }
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().expect("must be CallNode");
                let method = String::from_utf8_lossy(call.name().as_slice());
                if method == "[]"
                    && let Some(receiver) = call.receiver()
                {
                    return self.resolve_constant_path(&receiver, _parse_result);
                }
                "Unknown".to_string()
            }
            _ => "Unknown".to_string(),
        }
    }
}
