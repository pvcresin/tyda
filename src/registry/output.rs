use super::*;
use crate::rbs::ir as rbs_ir;
use crate::types::{CallableKind, TypeParamSig};

impl TypeRegistry {
    fn attr_writer_call_site_value_type(
        &self,
        class_name: &str,
        writer: &MethodDef,
    ) -> Option<Type> {
        if !matches!(
            self.method_visibility(class_name, writer.name.as_str(), false),
            Some(Visibility::Private | Visibility::Protected)
        ) {
            return None;
        }
        let _visit_guard = AttrWriterCallSiteVisitGuard::enter(class_name, writer.name.as_str())?;

        let data = self.class_data.get(class_name)?;
        let indexed =
            self.matching_call_site_indices(class_name, data, writer.name.as_str(), false);
        let mut values = Vec::new();
        let mut collect = |call_site: &CallSite| {
            if call_site.method_name.as_ref() != writer.name.as_str()
                || call_site.method_is_singleton
            {
                return true;
            }
            let Some(arg_type) = call_site.arg_types.first() else {
                return false;
            };
            if call_site.caller_context.is_some()
                && (Self::type_contains_param_ref(arg_type)
                    || Self::type_needs_deferred_resolution(arg_type))
            {
                return false;
            }
            let mut visiting = FxHashSet::default();
            let mut value_type =
                self.resolve_call_site_type_from_caller_context(call_site, arg_type, &mut visiting);
            if value_type == Type::Untyped || !Self::is_concrete_for_global_resolve(&value_type) {
                return false;
            }
            if call_site.caller_context.is_none() {
                value_type = value_type.widen_arg_for_param();
            }
            values.push(value_type);
            true
        };

        if let Some(indices) = indexed {
            for index in indices {
                let Ok(index) = usize::try_from(index) else {
                    return None;
                };
                if !collect(data.call_sites.get(index)) {
                    return None;
                }
            }
        } else {
            for call_site in &data.call_sites {
                if !collect(call_site) {
                    return None;
                }
            }
        }
        (!values.is_empty()).then(|| Type::from_type_vec(values))
    }

    pub(super) fn build_method_sigs_for_class(
        &self,
        class_name: &str,
        data: &ClassData,
    ) -> Vec<MethodSig> {
        let mut all_methods: Vec<MethodSig> = data
            .methods
            .iter()
            .map(|method| {
                let mut sig = self.build_method_sig(class_name, method);
                self.apply_declared_type_params(&mut sig, class_name, method);
                self.apply_inferred_type_params(&mut sig, class_name, method);
                // look up the visibility override from the sparse map. Both `private` and `protected` are
                // stored in the map (since RBS has no `protected`, the renderer collapses it to `private`).
                sig.is_private = data
                    .cold()
                    .method_visibility
                    .contains_key(&(method.name, method.is_singleton));
                sig
            })
            .collect();

        let external_rbs_sig_indexes: HashMap<(String, bool), usize> = all_methods
            .iter()
            .enumerate()
            .filter(|(_, method_sig)| method_sig.is_external_rbs_source())
            .map(|(index, method_sig)| ((method_sig.name.clone(), method_sig.is_singleton), index))
            .collect();
        let locally_annotated: HashSet<(&str, bool)> = data
            .methods
            .iter()
            .filter(|method| method.has_annotation() && !method.origin.is_rbs_file_source())
            .map(|method| (method.name.as_str(), method.is_singleton))
            .collect();
        for method_index in 0..all_methods.len() {
            let Some(&rbs_sig_index) = external_rbs_sig_indexes.get(&(
                all_methods[method_index].name.clone(),
                all_methods[method_index].is_singleton,
            )) else {
                continue;
            };
            if all_methods[method_index].origin.is_rbs_file_source()
                || locally_annotated.contains(&(
                    all_methods[method_index].name.as_str(),
                    all_methods[method_index].is_singleton,
                ))
                || method_index == rbs_sig_index
            {
                continue;
            }
            let (method_sig, rbs_sig) = if method_index < rbs_sig_index {
                let (before_rbs, rbs_and_after) = all_methods.split_at_mut(rbs_sig_index);
                (&mut before_rbs[method_index], &rbs_and_after[0])
            } else {
                let (before_method, method_and_after) = all_methods.split_at_mut(method_index);
                (&mut method_and_after[0], &before_method[rbs_sig_index])
            };
            // A generic declaration only reads correctly as a whole: `T` needs its `[T]`.
            if !rbs_sig.type_params.is_empty() {
                method_sig.type_params = rbs_sig.type_params.clone();
                method_sig.return_type = rbs_sig.return_type.clone();
                if method_sig.params.len() == rbs_sig.params.len() {
                    for (param, rbs_param) in method_sig.params.iter_mut().zip(&rbs_sig.params) {
                        param.param_type = rbs_param.param_type.clone();
                    }
                }
                if rbs_sig.block.is_some() {
                    method_sig.block = rbs_sig.block.clone();
                }
                continue;
            }
            if method_sig.return_type != Type::Untyped {
                method_sig.return_type = rbs_sig.return_type.clone();
            }
            for (param_index, param) in method_sig.params.iter_mut().enumerate() {
                if param.param_type == Type::Untyped
                    && let Some(rbs_param) = rbs_sig.params.get(param_index)
                    && rbs_param.param_type != Type::Untyped
                {
                    param.param_type = rbs_param.param_type.clone();
                }
            }
        }

        all_methods
    }

    pub fn build_classes(&self) -> Vec<ClassInfo> {
        let mut classes: Vec<ClassInfo> = self
            .class_data
            .iter()
            .map(|(name, data)| self.build_class_info(name, data, None))
            .collect();

        classes.sort_by(|a, b| a.name.cmp(&b.name));
        classes
    }

    pub fn build_output_classes(&self) -> Vec<ClassInfo> {
        let mut classes: Vec<ClassInfo> = self
            .class_data
            .iter()
            .filter(|(_, data)| data.user_defined)
            .map(|(name, data)| self.build_class_info(name, data, None))
            .collect();

        classes.sort_by(|a, b| a.name.cmp(&b.name));
        classes
    }

    pub fn build_output_top_level_constants(&self) -> Vec<ConstantSig> {
        let mut constants: Vec<ConstantSig> = self
            .class_data
            .get("Object")
            .map(|data| {
                data.constants
                    .values()
                    // lazy stdlib constants are lookup-only and are never emitted in the output.
                    .filter(|constant| !constant.external_source)
                    .map(|constant| self.output_constant_sig("Object", constant))
                    .collect()
            })
            .unwrap_or_default();
        constants.sort_by(|a, b| {
            a.loc
                .map(|loc| (loc.line, loc.column))
                .cmp(&b.loc.map(|loc| (loc.line, loc.column)))
                .then(a.name.cmp(&b.name))
        });
        constants
    }

    fn output_constant_sig(&self, class_name: &str, constant: &ConstantDef) -> ConstantSig {
        // A file read alone takes `X = NES::FPS` from another file for a class reference;
        // once all files are known, `NES::FPS` may name a value constant instead.
        if let Type::Singleton(target) = &constant.const_type
            && let Some(value_type) = self.value_constant_type(class_name, target.as_str())
        {
            return ConstantSig {
                name: constant.name.to_string(),
                const_type: self.proc_with_called_param_types(class_name, &value_type),
                alias_kind: None,
                loc: constant.loc,
                file_path: constant.file_path.as_deref().map(str::to_string),
            };
        }
        ConstantSig {
            name: constant.name.to_string(),
            const_type: self.proc_with_called_param_types(class_name, &constant.const_type),
            alias_kind: self.namespace_alias_kind(constant),
            loc: constant.loc,
            file_path: constant.file_path.as_deref().map(str::to_string),
        }
    }

    /// The type of the value constant `path` names from `scope`, when no class or module is
    /// declared there.
    fn value_constant_type(&self, scope: &str, path: &str) -> Option<Type> {
        let (mut scope, mut path) = (scope.to_string(), path.to_string());
        let mut seen = FxHashSet::default();
        loop {
            let (owner, name) = path.rsplit_once("::")?;
            let owner = self.resolve_lexical_class_ref(&scope, owner);
            let full = crate::sym::join_scope(&owner, name);
            if self.has_class_declaration(&full) || !seen.insert(full) {
                return None;
            }
            let ty = self
                .class_data
                .get(owner.as_str())?
                .constants
                .get(name)?
                .const_type
                .clone();
            match ty {
                Type::Singleton(next) => {
                    scope = owner;
                    path = next.to_string();
                }
                ty => return Some(ty),
            }
        }
    }

    /// The keyword must match the target's declaration; an alias whose target kind is
    /// unknown stays a `singleton(...)` constant, which is still valid RBS.
    fn namespace_alias_kind(&self, constant: &ConstantDef) -> Option<NamespaceAliasKind> {
        let recorded = match constant.alias {
            ConstantAlias::None => return None,
            ConstantAlias::Namespace => None,
            ConstantAlias::NamespaceOf(kind) => Some(kind),
        };
        let Type::Singleton(target) = &constant.const_type else {
            return None;
        };
        self.class_data
            .get(target.as_str())
            .map(|data| NamespaceAliasKind::of(data.is_module))
            .or(recorded)
    }

    /// `Sym: Ord` compares by string content, so this keeps the byte-stable
    /// render order of the previous `Vec<String>`.
    pub fn output_class_names(&self) -> Vec<Sym> {
        let mut names: Vec<Sym> = self
            .class_data
            .iter()
            .filter(|(_, data)| data.user_defined)
            .map(|(name, _)| *name)
            .collect();
        names.sort();
        names
    }

    pub fn build_output_class_info(&self, name: &str) -> Option<ClassInfo> {
        let data = self.class_data.get(name)?;
        data.user_defined
            .then(|| self.build_class_info(name, data, None))
    }

    /// Inference reads annotation names resolved in the class scope (`Outer::Inner`); the
    /// rendered signature names them as the annotation can, from inside the class.
    fn write_annotated_names_relative_to_class(&self, class_name: &str, method: &mut MethodSig) {
        let relative = |ty: &mut Type| *ty = self.relative_scoped_refs_in_type(class_name, ty);
        let relative_params = |params: &mut [Param]| {
            for param in params {
                relative(&mut param.param_type);
            }
        };
        let relative_block = |block: &mut Option<HoverBlockSig>| {
            if let Some(block) = block {
                relative_params(&mut block.params);
                relative(&mut block.return_type);
            }
        };
        relative_params(&mut method.params);
        relative(&mut method.return_type);
        relative_block(&mut method.block);
        for overload in &mut method.overloads {
            relative_params(&mut overload.params);
            relative(&mut overload.return_type);
            relative_block(&mut overload.block);
        }
    }

    pub(super) fn build_class_info(
        &self,
        name: &str,
        data: &ClassData,
        file_filter: Option<&str>,
    ) -> ClassInfo {
        let mut all_methods = self.build_method_sigs_for_class(name, data);
        // synthesize dirty-family methods from the skeleton pattern to byte-match the old materialized version.
        self.splice_dirty_pattern_methods(name, data, &mut all_methods);
        for method in &mut all_methods {
            self.finalize_sig_types(name, method);
        }
        for method in all_methods
            .iter_mut()
            .filter(|method| method.rbs_annotated && method.origin.is_rbs_inline())
        {
            self.write_annotated_names_relative_to_class(name, method);
        }

        // emit an RBS `alias` (and skip the `def`) when the alias target is rendered in the same class.
        let mut alias_sigs: Vec<MethodAliasSig> = Vec::new();
        let mut aliased_out: std::collections::HashSet<(String, bool)> =
            std::collections::HashSet::new();
        for alias in &data.cold().method_aliases {
            let canon = self.canonical_method_name(name, &alias.old_name, alias.is_singleton);
            if canon == alias.new_name {
                continue;
            }
            let target_renderable = all_methods
                .iter()
                .any(|m| m.name == canon && m.is_singleton == alias.is_singleton);
            let new_present = all_methods
                .iter()
                .any(|m| m.name == alias.new_name && m.is_singleton == alias.is_singleton);
            if target_renderable
                && new_present
                && aliased_out.insert((alias.new_name.clone(), alias.is_singleton))
            {
                alias_sigs.push(MethodAliasSig {
                    new_name: alias.new_name.clone(),
                    old_name: canon,
                    is_singleton: alias.is_singleton,
                    loc: alias.loc,
                });
            }
        }
        let all_methods: Vec<MethodSig> = all_methods
            .into_iter()
            .filter(|m| !aliased_out.contains(&(m.name.clone(), m.is_singleton)))
            .collect();
        alias_sigs.sort_by(|a, b| {
            a.loc
                .map(|loc| (loc.line, loc.column))
                .cmp(&b.loc.map(|loc| (loc.line, loc.column)))
                .then(a.new_name.cmp(&b.new_name))
        });

        let mixins: Vec<(String, String)> = data
            .mixins
            .iter()
            // The `[Elem]` header already declares the generic; Sorbet's runtime module adds nothing.
            .filter(|m| {
                !m.external_source
                    && !(m.kind == MixinKind::Extend && m.module_name.as_ref() == "T::Generic")
            })
            .map(|m| {
                let kind_str = match m.kind {
                    MixinKind::Include => "include",
                    MixinKind::Extend => "extend",
                    MixinKind::Prepend => "prepend",
                };
                let module_name = self.rbs_mixin_name(name, &m.module_name);
                let module_name = if m.type_args.is_empty() && m.untyped_type_arity > 0 {
                    let args = vec!["untyped"; usize::from(m.untyped_type_arity)];
                    format!("{module_name}[{}]", args.join(", "))
                } else {
                    self.name_with_type_args(name, &module_name, &m.type_args)
                };
                (kind_str.to_string(), module_name)
            })
            .collect();

        let mut constants: Vec<ConstantSig> = data
            .constants
            .values()
            .filter(|constant| !constant.external_source)
            .filter(|constant| {
                file_filter.is_none_or(|file_path| constant.file_path.as_deref() == Some(file_path))
            })
            .map(|constant| {
                let mut sig = self.output_constant_sig(name, constant);
                sig.const_type = self.finalize_output_type(name, &sig.const_type);
                sig
            })
            .collect();
        constants.sort_by(|a, b| {
            a.loc
                .map(|loc| (loc.line, loc.column))
                .cmp(&b.loc.map(|loc| (loc.line, loc.column)))
                .then(a.name.cmp(&b.name))
        });

        ClassInfo {
            name: name.to_string(),
            type_params: self.class_type_param_decls(name, data),
            methods: all_methods,
            aliases: alias_sigs,
            constants,
            sorbet_modifier_comments: data.cold().sorbet_modifier_comments.clone(),
            embedded_rbs: data.cold().embedded_rbs.clone(),
            // Compact declarations (`class A::B < C`) do not resolve `C` from `A`, so write the full name.
            superclass: data.superclass.as_ref().map(|superclass| {
                let superclass = self.resolve_superclass_ref_borrow(name, superclass);
                self.name_with_type_args(name, superclass, &data.cold().superclass_type_args)
            }),
            mixins,
            is_module: data.is_module,
            loc: data.loc,
            file_path: data.file_path.as_deref().map(str::to_string),
        }
    }

    /// The type as RBS reads it from the compact declaration of `owner`:
    /// - A bare name that no class declares names the class Ruby's constant lookup finds from
    ///   `owner`: its lexical scope, then its ancestors (`Version` from the superclass
    ///   `Abstract` is `Abstract::Version`). A method that reads a class defined later keeps
    ///   the bare name until then.
    /// - `singleton(X)` of a constant that holds a value is that value's type.
    /// - A generic class written without type arguments (`NoMethodError` from a `rescue`, `Set`
    ///   from `is_a?`) gets `untyped` for each type parameter, as RBS requires.
    fn finalize_output_type(&self, owner: &str, ty: &Type) -> Type {
        match ty {
            Type::Class(name) => {
                let name = self
                    .output_class_name(owner, name.as_str())
                    .map_or(*name, |full| Sym::new(&full));
                let arity = self.class_type_param_count(name.trim_scope_prefix());
                if arity == 0 || matches!(name.as_ref(), "Array" | "Hash") {
                    Type::Class(name)
                } else {
                    Type::Generic {
                        base: name,
                        args: vec![Type::Untyped; arity].into(),
                    }
                }
            }
            Type::Singleton(name) => {
                // A constant read before its file is analyzed stands in for its value. A single
                // file widens that value as a default, so this does the same.
                let value = self
                    .value_constant_type(owner, name.as_str())
                    .or_else(|| self.lexical_value_constant_type(owner, name.as_str()));
                if let Some(value) = value {
                    return self.finalize_output_type(owner, &value.widen().widen_tuple_to_array());
                }
                self.output_class_name(owner, name.as_str())
                    .map_or_else(|| ty.clone(), |full| Type::Singleton(Sym::new(&full)))
            }
            Type::Generic { base, args } => Type::Generic {
                base: self
                    .output_class_name(owner, base.as_str())
                    .map_or(*base, |full| Sym::new(&full)),
                args: args
                    .iter()
                    .map(|arg| self.finalize_output_type(owner, arg))
                    .collect(),
            },
            Type::Union(parts) => Type::Union(
                parts
                    .iter()
                    .map(|part| self.finalize_output_type(owner, part))
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(self.finalize_output_type(owner, inner))))
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(
                proc_type.map_types(|part| self.finalize_output_type(owner, part)),
            )),
            other => other.map_children(|part| self.finalize_output_type(owner, part)),
        }
    }

    fn finalize_sig_types(&self, owner: &str, sig: &mut MethodSig) {
        let fix_params = |params: &mut Vec<Param>| {
            for param in params {
                param.param_type = self.finalize_output_type(owner, &param.param_type);
            }
        };
        let fix_block = |block: &mut Option<HoverBlockSig>| {
            if let Some(block) = block {
                for param in &mut block.params {
                    param.param_type = self.finalize_output_type(owner, &param.param_type);
                }
                block.return_type = self.finalize_output_type(owner, &block.return_type);
            }
        };
        fix_params(&mut sig.params);
        sig.return_type = self.finalize_output_type(owner, &sig.return_type);
        fix_block(&mut sig.block);
        for overload in &mut sig.overloads {
            fix_params(&mut overload.params);
            overload.return_type = self.finalize_output_type(owner, &overload.return_type);
            fix_block(&mut overload.block);
        }
    }

    /// Whether some class, module or constant is declared under the full name `name`.
    fn declares_output_name(&self, name: &str) -> bool {
        self.has_class_declaration(name)
            || self.class_type_param_count(name) > 0
            || self.is_external_class_name(name)
            || self.output_constant_def(name).is_some()
    }

    fn output_constant_def(&self, full_name: &str) -> Option<&ConstantDef> {
        let (owner, name) = full_name.rsplit_once("::").unwrap_or(("Object", full_name));
        self.class_data.get(owner)?.constants.get(name)
    }

    /// The full name of a bare `name` written in `owner`, when no class declares `name` as
    /// it is. A namespace alias constant reads as its target.
    fn output_class_name(&self, owner: &str, name: &str) -> Option<String> {
        if name.starts_with("::") || self.declares_output_name(name) {
            return None;
        }
        let found = |candidate: &str| -> Option<String> {
            if self.has_class_declaration(candidate) {
                return Some(candidate.to_string());
            }
            let constant = self.output_constant_def(candidate)?;
            match (&constant.alias, &constant.const_type) {
                (alias, Type::Singleton(target)) if alias.is_namespace() => {
                    Some(target.trim_scope_prefix().to_string())
                }
                _ => None,
            }
        };
        let mut scope = owner;
        while !scope.is_empty() && scope != "Object" {
            if let Some(full) = found(&crate::sym::join_scope(scope, name)) {
                return Some(full);
            }
            scope = scope.rsplit_once("::").map_or("", |(outer, _)| outer);
        }
        self.source_ancestors(owner)
            .iter()
            .find_map(|ancestor| found(&crate::sym::join_scope(ancestor, name)))
    }

    /// The value of the bare constant `name` written in `owner`, found in its lexical scope.
    fn lexical_value_constant_type(&self, owner: &str, name: &str) -> Option<Type> {
        if name.contains("::") || self.declares_output_name(name) {
            return None;
        }
        let mut scope = owner;
        while !scope.is_empty() && scope != "Object" {
            let full = crate::sym::join_scope(scope, name);
            if self.has_class_declaration(&full) {
                return None;
            }
            if let Some(constant) = self.output_constant_def(&full) {
                return (!constant.alias.is_namespace()
                    && !matches!(constant.const_type, Type::Singleton(_)))
                .then(|| constant.const_type.clone());
            }
            scope = scope.rsplit_once("::").map_or("", |(outer, _)| outer);
        }
        None
    }

    /// The superclasses and mixins of `class_name` that the registry declares, nearest first.
    fn source_ancestors(&self, class_name: &str) -> Vec<String> {
        let mut ancestors: Vec<String> = Vec::new();
        let mut queue = std::collections::VecDeque::from([class_name.to_string()]);
        while let Some(current) = queue.pop_front() {
            let Some(data) = self.class_data.get(current.as_str()) else {
                continue;
            };
            let mixins = data
                .mixins
                .iter()
                .map(|mixin| self.resolve_scoped_class_ref(&current, &mixin.module_name));
            let superclass = self.get_superclass(&current).map(str::to_string);
            for next in mixins.chain(superclass) {
                if next != class_name && !ancestors.contains(&next) {
                    ancestors.push(next.clone());
                    queue.push_back(next);
                }
            }
        }
        ancestors
    }

    fn splice_dirty_pattern_methods(
        &self,
        class_name: &str,
        data: &ClassData,
        all_methods: &mut Vec<MethodSig>,
    ) {
        let Some(pattern) = &data.cold().dirty_method_pattern else {
            return;
        };
        // set of real method names (instance side). Skip any synthesized name that collides.
        let present: std::collections::HashSet<&str> = all_methods
            .iter()
            .filter(|m| !m.is_singleton)
            .map(|m| m.name.as_str())
            .collect();
        let by_column = pattern.enumerate_methods_by_column(&|name| present.contains(name));
        if by_column.iter().all(|(_, methods)| methods.is_empty()) {
            return;
        }
        // prepare the synthesized sig and candidate anchor name for each column.
        let mut rebuilt: Vec<MethodSig> = Vec::with_capacity(
            all_methods.len() + by_column.iter().map(|(_, m)| m.len()).sum::<usize>(),
        );
        // anchor name -> that column's synthesized sig list. The anchor is uniquely derived from the column name.
        let mut pending: FxHashMap<String, Vec<MethodSig>> = FxHashMap::default();
        // fallback for columns with no anchor method at all (placed at the end of the schema block).
        let mut orphan: Vec<MethodSig> = Vec::new();
        for (col, methods) in by_column {
            if methods.is_empty() {
                continue;
            }
            let sigs: Vec<MethodSig> = methods
                .iter()
                .map(|m| self.build_method_sig(class_name, m))
                .collect();
            let col = col.as_str();
            let predicate = format!("{col}?");
            let writer = format!("{col}=");
            let anchor = if present.contains(predicate.as_str()) {
                Some(predicate)
            } else if present.contains(writer.as_str()) {
                Some(writer)
            } else if present.contains(col) {
                Some(col.to_string())
            } else {
                None
            };
            match anchor {
                Some(anchor) => {
                    pending.entry(anchor).or_default().extend(sigs);
                }
                None => orphan.extend(sigs),
            }
        }
        // detect the position of the last real method (reader/writer/predicate) in the
        // schema block, and emit orphans right after it.
        let last_schema_anchor: Option<usize> = all_methods
            .iter()
            .rposition(|m| pending.contains_key(m.name.as_str()));
        for (idx, method) in all_methods.drain(..).enumerate() {
            let anchored = pending.remove(method.name.as_str());
            rebuilt.push(method);
            if let Some(sigs) = anchored {
                rebuilt.extend(sigs);
            }
            if Some(idx) == last_schema_anchor && !orphan.is_empty() {
                rebuilt.append(&mut orphan);
            }
        }
        // if there's no `last_schema_anchor` (no anchor methods at all), put orphans at the end.
        if !orphan.is_empty() {
            rebuilt.append(&mut orphan);
        }
        *all_methods = rebuilt;
    }

    /// RBS looks up a mixin name in the class first, so `include M::M` in `module M` reads as
    /// `M::M::M`. Such names get a `::` prefix.
    fn rbs_mixin_name(&self, owner: &str, raw_name: &str) -> String {
        let full_name = self.resolve_scoped_class_ref_borrow(owner, raw_name);
        if full_name.starts_with("::") {
            return full_name.to_string();
        }
        let head = full_name.split("::").next().unwrap_or(full_name);
        if self
            .class_data
            .contains_key(format!("{owner}::{head}").as_str())
        {
            format!("::{full_name}")
        } else {
            full_name.to_string()
        }
    }

    /// `[unchecked out T < Bound = Default]` entries for the class header. RBS rejects a class
    /// redeclared with different type parameters, so these follow the declaration exactly.
    fn name_with_type_args(&self, owner: &str, name: &str, args: &[rbs_ir::RbsType]) -> String {
        if args.is_empty() {
            return name.to_string();
        }
        let args: Vec<String> = args
            .iter()
            .map(|arg| {
                crate::rbs::import::convert_imported_rbs_type(arg, self.type_aliases(), Some(owner))
                    .to_string()
            })
            .collect();
        format!("{name}[{}]", args.join(", "))
    }

    fn class_type_param_decls(&self, class_name: &str, data: &ClassData) -> Vec<String> {
        let cold = data.cold();
        cold.class_type_params
            .iter()
            .map(|name| {
                let mut decl = String::new();
                if let Some((_, modifiers)) = cold
                    .class_type_param_modifiers
                    .iter()
                    .find(|(param, _)| param == name)
                {
                    if modifiers.unchecked {
                        decl.push_str("unchecked ");
                    }
                    match modifiers.variance {
                        Some(rbs_sys::Variance::Covariant) => decl.push_str("out "),
                        Some(rbs_sys::Variance::Contravariant) => decl.push_str("in "),
                        None => {}
                    }
                }
                decl.push_str(name);
                if let Some((_, bound)) = cold
                    .class_type_param_bounds
                    .iter()
                    .find(|(param, _)| param == name)
                {
                    let bound = crate::rbs::import::convert_imported_rbs_type(
                        bound,
                        self.type_aliases(),
                        Some(class_name),
                    );
                    decl.push_str(&format!(" < {bound}"));
                }
                if let Some((_, default)) = cold
                    .class_type_param_defaults
                    .iter()
                    .find(|(param, _)| param == name)
                {
                    decl.push_str(&format!(" = {default}"));
                }
                decl
            })
            .collect()
    }

    /// A required parameter that is only passed to the return value renders as a type parameter,
    /// `[T] (T x) -> T`, since the body accepts any value. One that the body also uses otherwise
    /// takes its callers' types as the bound, `[T < A | B] (T x) -> T`. A proc parameter whose
    /// result the method returns renders with the result as a type parameter,
    /// `[X, R] (^(X) -> R f, X x) -> R`.
    fn apply_inferred_type_params(
        &self,
        sig: &mut MethodSig,
        owner_class: &str,
        method: &MethodDef,
    ) {
        if method.has_annotation()
            || method.attr_ivar.is_some()
            || method.origin.is_rbs_file_source()
            || !sig.type_params.is_empty()
        {
            return;
        }
        let Some(flows) = self.param_flows(owner_class, method.name.as_str(), method.is_singleton)
        else {
            return;
        };
        let positional_slots: Vec<usize> = sig
            .params
            .iter()
            .enumerate()
            .filter(|(_, param)| {
                matches!(
                    param.kind,
                    ParamKind::Required | ParamKind::Optional | ParamKind::Rest
                )
            })
            .map(|(slot, _)| slot)
            .collect();
        let original_params = sig.params.clone();
        // Parameters that can become type parameters: position, slot and upper bound.
        let mut candidates: Vec<(usize, usize, Option<Type>)> = Vec::new();
        for &(position, flow) in flows.params.iter() {
            let Some(&slot) = positional_slots.get(position) else {
                continue;
            };
            let upper_bound = match flow {
                ParamFlow::PassThrough => None,
                ParamFlow::Constrained => {
                    let callers = &original_params[slot].param_type;
                    if matches!(callers.to_string().as_str(), "untyped" | "bot" | "nil") {
                        continue;
                    }
                    Some(callers.clone())
                }
                ParamFlow::Called => continue,
            };
            candidates.push((position, slot, upper_bound));
        }
        // Proc parameters the body calls, with the argument types of the calls. Any object with
        // `call` fits, so only procs from callers, or no callers at all, make it a proc type.
        let has_callers = || {
            self.class_data.get(owner_class).is_some_and(|data| {
                data.call_sites.iter().any(|site| {
                    &*site.method_name == method.name.as_str()
                        && site.method_is_singleton == method.is_singleton
                })
            }) || !self
                .ancestor_self_call_sites(owner_class, method.name.as_str(), method.is_singleton)
                .is_empty()
        };
        let proc_params: Vec<(usize, usize, &[Type])> = flows
            .proc_calls
            .iter()
            .filter_map(|(position, arg_types)| {
                let slot = *positional_slots.get(*position)?;
                let callers = &original_params[slot].param_type;
                let is_proc = |ty: &Type| {
                    matches!(ty, Type::Proc(proc_type) if proc_type.kind == CallableKind::Proc)
                };
                let accepts = match callers {
                    Type::Union(parts) => parts.iter().all(is_proc),
                    other => is_proc(other) || (other.to_string() == "untyped" && !has_callers()),
                };
                accepts.then_some((*position, slot, arg_types.as_ref()))
            })
            .collect();
        let body_form = proc_call_results_as_slots(
            &flows.return_type,
            &proc_params
                .iter()
                .map(|(position, _, _)| *position)
                .collect::<Vec<_>>(),
        );
        // A block whose value the method returns renders as one more type parameter.
        let has_block_return = sig.block.is_some() && mentions_block_return(&body_form);
        if candidates.is_empty() && !has_block_return && proc_params.is_empty() {
            return;
        }
        let yield_types = self
            .lookup_method_block_meta(owner_class, method.name.as_str(), method.is_singleton)
            .map(|meta| meta.yield_param_types.clone())
            .unwrap_or_default();
        let resolve_part = |part: &Type, bindings: &HashMap<usize, Sym>| {
            let _hop_memo = super::DeferredHopMemoScope::enter();
            let raw = substitute_bare_param_refs(part, bindings);
            let raw = self.resolve_block_return_refs(owner_class, method, &raw);
            let raw = if Self::type_contains_param_ref(&raw) {
                self.resolve_param_refs_from_resolved(&raw, &original_params)
            } else {
                raw
            };
            let resolved =
                self.resolve_deferred_refs_for_context_owned(owner_class, method.is_singleton, raw);
            if Self::type_contains_param_ref(&resolved) {
                self.resolve_param_refs_from_resolved(&resolved, &original_params)
            } else {
                resolved
            }
        };
        // The resolved return keeps its precision; only the places where the body returns a bound
        // parameter itself become its type parameter.
        let render_return = |bindings: &HashMap<usize, Sym>, block_return: Option<Sym>| {
            graft_type_params(
                &body_form,
                &sig.return_type,
                bindings,
                block_return,
                &|part: &Type| resolve_part(part, bindings),
            )
        };
        // A type parameter that shows in neither the return nor the block relates nothing. Find
        // them with placeholder names first, so only the kept ones compete for short names.
        let placeholder = |index: usize| Sym::new(format!("__type_param_{index}"));
        let mut placeholder_bindings: HashMap<usize, Sym> = candidates
            .iter()
            .enumerate()
            .map(|(index, (position, _, _))| (*position, placeholder(index)))
            .collect();
        for (index, (position, _, _)) in proc_params.iter().enumerate() {
            placeholder_bindings.insert(
                proc_result_slot(*position),
                placeholder(candidates.len() + index),
            );
        }
        let block_placeholder = Sym::new("__type_param_return");
        let probe = render_return(
            &placeholder_bindings,
            has_block_return.then_some(block_placeholder),
        );
        let kept_proc_results: Vec<usize> = proc_params
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                type_mentions_class(&probe, placeholder(candidates.len() + index).as_str())
            })
            .map(|(_, (position, _, _))| *position)
            .collect();
        let passed_to_proc = |position: usize| {
            yield_types
                .iter()
                .chain(
                    proc_params
                        .iter()
                        .flat_map(|(_, _, arg_types)| arg_types.iter()),
                )
                .any(|ty| matches!(ty, Type::ParamRef(index) if *index == position))
        };
        let kept: Vec<&(usize, usize, Option<Type>)> = candidates
            .iter()
            .enumerate()
            .filter(|(index, (position, _, _))| {
                type_mentions_class(&probe, placeholder(*index).as_str())
                    || passed_to_proc(*position)
            })
            .map(|(_, candidate)| candidate)
            .collect();
        let keep_block_return =
            has_block_return && type_mentions_class(&probe, block_placeholder.as_str());
        if kept.is_empty() && !keep_block_return && kept_proc_results.is_empty() {
            return;
        }
        let mut bases: Vec<&str> = kept
            .iter()
            .map(|(_, slot, _)| original_params[*slot].name.as_str())
            .collect();
        if keep_block_return {
            bases.push("return");
        }
        bases.extend(kept_proc_results.iter().map(|_| "return"));
        let names = type_param_names(&bases, self.get_class_type_params(owner_class));
        let mut bindings: HashMap<usize, Sym> = kept
            .iter()
            .zip(&names)
            .map(|((position, _, _), name)| (*position, Sym::new(name)))
            .collect();
        let block_return = keep_block_return.then(|| Sym::new(&names[kept.len()]));
        let proc_result_names = &names[kept.len() + usize::from(keep_block_return)..];
        for (position, name) in kept_proc_results.iter().zip(proc_result_names) {
            bindings.insert(proc_result_slot(*position), Sym::new(name));
        }
        let return_type = render_return(&bindings, block_return);
        let mut type_params: Vec<TypeParamSig> = Vec::new();
        for ((position, slot, upper_bound), name) in kept.iter().copied().zip(&names) {
            debug_assert!(bindings.contains_key(position));
            sig.params[*slot].param_type = Type::Class(Sym::new(name));
            type_params.push(TypeParamSig {
                name: name.clone(),
                upper_bound: upper_bound.clone(),
                lower_bound: None,
            });
        }
        for &(position, slot, arg_types) in &proc_params {
            let result = bindings.get(&proc_result_slot(position)).copied();
            let relates = result.is_some()
                || arg_types
                    .iter()
                    .any(|ty| mentions_bound_param(ty, &bindings));
            if !relates {
                continue;
            }
            sig.params[slot].param_type = Type::proc(
                arg_types
                    .iter()
                    .map(|ty| resolve_part(ty, &bindings).widen_arg_for_param())
                    .collect(),
                result.map_or(Type::Untyped, Type::Class),
                true,
                None,
            );
        }
        if let Some(block) = sig.block.as_mut() {
            for (param, yielded) in block.params.iter_mut().zip(&yield_types) {
                if let Type::ParamRef(index) = yielded
                    && let Some(name) = bindings.get(index)
                {
                    param.param_type = Type::Class(*name);
                }
            }
            if let Some(name) = block_return {
                block.return_type = Type::Class(name);
            }
        }
        if let Some(name) = block_return {
            type_params.push(TypeParamSig {
                name: name.to_string(),
                upper_bound: None,
                lower_bound: None,
            });
        }
        for name in proc_result_names {
            type_params.push(TypeParamSig {
                name: name.clone(),
                upper_bound: None,
                lower_bound: None,
            });
        }
        sig.return_type = return_type;
        sig.type_params = type_params;
    }

    /// Inference reads a declared method type parameter as `untyped`; the rendered signature
    /// keeps it by name, with its bounds.
    fn apply_declared_type_params(
        &self,
        sig: &mut MethodSig,
        owner_class: &str,
        method: &MethodDef,
    ) {
        let Some(primary) = method.rbs_method_types.first() else {
            return;
        };
        self.apply_method_type_params(
            primary,
            owner_class,
            &mut sig.type_params,
            &mut sig.params,
            &mut sig.return_type,
            sig.block.as_mut(),
        );
        if !method.extra_overloads.is_empty() {
            return;
        }
        for (overload, method_type) in sig
            .overloads
            .iter_mut()
            .zip(method.rbs_method_types.iter().skip(1))
        {
            self.apply_method_type_params(
                method_type,
                owner_class,
                &mut overload.type_params,
                &mut overload.params,
                &mut overload.return_type,
                overload.block.as_mut(),
            );
        }
    }

    fn apply_method_type_params(
        &self,
        method_type: &rbs_ir::MethodType,
        owner_class: &str,
        type_params: &mut Vec<TypeParamSig>,
        params: &mut [Param],
        return_type: &mut Type,
        block: Option<&mut HoverBlockSig>,
    ) {
        if method_type.type_params.is_empty() {
            return;
        }
        let bindings: HashMap<String, Type> = method_type
            .type_params
            .iter()
            .map(|name| (name.to_string(), Type::Class(*name)))
            .collect();
        let aliases = self.type_aliases();
        let convert = |ty: &rbs_ir::RbsType| {
            crate::rbs::import::convert_imported_rbs_type_with_bindings(
                ty,
                aliases,
                Some(owner_class),
                &bindings,
            )
        };
        let bound_of = |bounds: &[(Sym, rbs_ir::RbsType)], name: &Sym| {
            bounds
                .iter()
                .find(|(bound_name, _)| bound_name == name)
                .map(|(_, bound)| convert(bound))
        };
        *type_params = method_type
            .type_params
            .iter()
            .map(|name| TypeParamSig {
                name: name.to_string(),
                upper_bound: bound_of(&method_type.type_param_bounds, name),
                lower_bound: bound_of(&method_type.type_param_lower_bounds, name),
            })
            .collect();
        let declared = build_params_from_function_type(
            &method_type.function_type,
            &[],
            aliases,
            Some(owner_class),
            &bindings,
        );
        let mut positional: Vec<&mut Param> = params
            .iter_mut()
            .filter(|param| param.kind != ParamKind::Block)
            .collect();
        if positional.len() == declared.len() {
            for (param, declared) in positional.iter_mut().zip(declared) {
                param.param_type = declared.param_type;
            }
        }
        *return_type = convert(&method_type.function_type.return_type);
        if let (Some(block), Some(declared_block)) = (block, method_type.block.as_ref()) {
            let declared = build_params_from_function_type(
                &declared_block.function_type,
                &[],
                aliases,
                Some(owner_class),
                &bindings,
            );
            if block.params.len() == declared.len() {
                for (param, declared) in block.params.iter_mut().zip(declared) {
                    param.param_type = declared.param_type;
                }
            }
            block.return_type = convert(&declared_block.function_type.return_type);
        }
    }

    pub(super) fn build_method_sig(&self, class_name: &str, method: &MethodDef) -> MethodSig {
        self.build_method_sig_for_receiver(class_name, class_name, method)
    }

    /// A lambda argument whose result is decided only by a later call (it reads its own
    /// parameters) renders as `Proc`; a signature takes that result as unknown.
    pub(super) fn rendered_params(&self, receiver_class: &str, method: &MethodDef) -> Vec<Param> {
        let mut params = self.resolve_params(receiver_class, method);
        for param in &mut params {
            if let Type::Proc(proc_type) = &mut param.param_type
                && !Self::is_concrete_for_global_resolve(&proc_type.return_type)
                && format!("{:#}", proc_type.return_type) == "untyped"
            {
                proc_type.return_type = Type::Untyped;
            }
        }
        params
    }

    /// The return of a source method that is not an attribute, resolved as its signature shows
    /// it. `params` gives the rendered parameters, asked for only when the return reads them.
    pub(super) fn resolve_source_return(
        &self,
        owner_class: &str,
        method: &MethodDef,
        params: impl FnOnce() -> Vec<Param>,
    ) -> Type {
        let _hop_memo = super::DeferredHopMemoScope::enter();
        let mut params = Some(params);
        let mut rendered: Option<Vec<Param>> = None;
        let mut params_of = || -> Vec<Param> {
            if let Some(make) = params.take() {
                rendered = Some(make());
            }
            rendered.clone().unwrap_or_default()
        };
        let raw_return_type =
            self.resolve_block_return_refs(owner_class, method, &method.raw_return_type);
        let substituted = if Self::type_contains_param_ref(&raw_return_type) {
            self.resolve_param_refs_from_resolved(&raw_return_type, &params_of())
        } else {
            raw_return_type
        };
        let resolved = self.resolve_deferred_refs_for_context_owned(
            owner_class,
            method.is_singleton,
            substituted,
        );
        let resolved = if Self::type_contains_param_ref(&resolved) {
            self.resolve_param_refs_from_resolved(&resolved, &params_of())
        } else {
            resolved
        };
        // Ending in an abstract method does not make the module method always raise: the
        // classes that mix the module in replace that method.
        if resolved == Type::Bot {
            self.abstract_self_call_override_return(owner_class, method)
                .unwrap_or(resolved)
        } else {
            resolved
        }
    }

    pub(super) fn build_method_sig_for_receiver(
        &self,
        receiver_class: &str,
        owner_class: &str,
        method: &MethodDef,
    ) -> MethodSig {
        let mut params = self.rendered_params(receiver_class, method);
        if method
            .rbs_method_types
            .iter()
            .any(|method_type| method_type.block.is_some())
        {
            params.retain(|param| param.kind != ParamKind::Block);
        }
        let block = self.resolve_method_block(owner_class, method, &params);
        let mut return_type = if method.attr_ivar.is_some()
            && method.has_annotation()
            && method.raw_return_type != Type::Untyped
            && Self::is_concrete_for_global_resolve(&method.raw_return_type)
        {
            method.raw_return_type.clone()
        } else if let Some(ref ivar) = method.attr_ivar {
            let ivar_type = if method.is_singleton {
                self.lookup_singleton_ivar_type(receiver_class, ivar)
            } else {
                self.lookup_ivar_type(receiver_class, ivar)
            };
            match ivar_type {
                Some(Type::Untyped)
                | None
                | Some(Type::ParamRef(_))
                | Some(Type::KeywordParamRef(_)) => {
                    let from_init = if method.is_singleton {
                        None
                    } else {
                        self.infer_attr_type_from_initialize(receiver_class, ivar)
                    };
                    match from_init {
                        Some(ref ty) if Self::is_concrete_for_global_resolve(ty) => ty.clone(),
                        _ => method.raw_return_type.clone(),
                    }
                }
                // `f ? A.make : nil` keeps the call as a union member. One that stays unknown
                // keeps the value unresolved, as before.
                Some(ref deferred @ Type::Union(_))
                    if Self::holds_deferred_ivar_value(deferred) =>
                {
                    let resolved = self.resolve_deferred_ivar_value(
                        receiver_class,
                        method.is_singleton,
                        ivar,
                        deferred,
                    );
                    if resolved != Type::Untyped && Self::is_concrete_for_global_resolve(&resolved)
                    {
                        resolved
                    } else {
                        deferred.clone()
                    }
                }
                Some(
                    ref deferred @ (Type::IvarRef(_)
                    | Type::MethodReturnRef(..)
                    | Type::BlockCallRef(..)
                    | Type::ReceiverMethodRef(..)
                    | Type::DeferredSafeNavigation(..)),
                ) => {
                    let resolved = self.resolve_deferred_refs_for_context(
                        receiver_class,
                        method.is_singleton,
                        deferred,
                    );
                    if Self::is_concrete_for_global_resolve(&resolved) && resolved != Type::Untyped
                    {
                        resolved
                    } else {
                        let from_init = if method.is_singleton {
                            None
                        } else {
                            self.infer_attr_type_from_initialize(receiver_class, ivar)
                        };
                        match from_init {
                            Some(ref ty) if Self::is_concrete_for_global_resolve(ty) => ty.clone(),
                            _ => {
                                if resolved != Type::Untyped
                                    && !matches!(
                                        resolved,
                                        Type::IvarRef(_)
                                            | Type::MethodReturnRef(..)
                                            | Type::BlockCallRef(..)
                                            | Type::ReceiverMethodRef(..)
                                            | Type::DeferredSafeNavigation(..)
                                    )
                                {
                                    resolved
                                } else {
                                    method.raw_return_type.clone()
                                }
                            }
                        }
                    }
                }
                Some(ty) => ty,
            }
        } else {
            self.resolve_source_return(owner_class, method, || params.clone())
        };
        // detect attr getters by unioning in external setter assignment types too (prevents widen explosion within the same class).
        if !method.is_singleton
            && !method.name.ends_with('=')
            && method.attr_ivar.is_some()
            && let Some(setter) =
                self.lookup_method_def(receiver_class, &format!("{}=", method.name), false)
            && setter.attr_ivar == method.attr_ivar
            && !method.has_annotation()
            && !setter.has_annotation()
        {
            if let Some(value_type) = self.attr_writer_call_site_value_type(receiver_class, setter)
                && Self::is_concrete_for_global_resolve(&return_type)
            {
                return_type = return_type.union_with(value_type);
            } else {
                let setter_params = self.rendered_params(receiver_class, setter);
                if let Some(value) = setter_params.first()
                    && Self::is_concrete_for_global_resolve(&value.param_type)
                {
                    return_type = if Self::is_concrete_for_global_resolve(&return_type) {
                        return_type.union_with(value.param_type.clone()).widen()
                    } else {
                        value.param_type.clone()
                    };
                }
            }
        }
        // A class-level attr written only from outside reads `nil` until the first write.
        if method.is_singleton
            && !method.name.ends_with('=')
            && method.attr_ivar.is_some()
            && !Self::is_concrete_for_global_resolve(&return_type)
            && let Some(setter) =
                self.lookup_method_def(receiver_class, &format!("{}=", method.name), true)
            && setter.attr_ivar == method.attr_ivar
            && !method.has_annotation()
            && !setter.has_annotation()
            && let Some(value) = self.rendered_params(receiver_class, setter).first()
            && Self::is_concrete_for_global_resolve(&value.param_type)
            && value.param_type != Type::Untyped
        {
            return_type = value.param_type.clone().union_with(Type::Nil);
        }
        if method.name.ends_with('=')
            && method.attr_ivar.is_some()
            && let [param] = params.as_mut_slice()
        {
            if !method.has_annotation() && Self::is_concrete_for_global_resolve(&param.param_type) {
                return_type = param.param_type.clone().widen_arg_for_param();
            } else if !Self::is_concrete_for_global_resolve(&param.param_type)
                && Self::is_concrete_for_global_resolve(&return_type)
            {
                param.param_type = return_type.clone().widen_arg_for_param();
                if !method.has_annotation() {
                    return_type = param.param_type.clone();
                }
            }
        }

        let overloads: Vec<OverloadSig> = if !method.extra_overloads.is_empty() {
            method
                .extra_overloads
                .iter()
                .map(|o| {
                    let ol_params: Vec<Param> = o
                        .param_types
                        .iter()
                        .enumerate()
                        .map(|(i, (ty, kind))| {
                            let pname =
                                method.param_name_at(i).unwrap_or_else(|| format!("arg{i}"));
                            Param {
                                name: pname,
                                param_type: ty.clone(),
                                kind: *kind,
                            }
                        })
                        .collect();
                    OverloadSig {
                        type_params: Vec::new(),
                        params: ol_params,
                        return_type: o.return_type.clone(),
                        block: None,
                    }
                })
                .collect()
        } else if method.rbs_method_types.len() > 1 {
            method.rbs_method_types[1..]
                .iter()
                .map(|mt| {
                    let ft = &mt.function_type;
                    let param_names = method.effective_param_names();
                    let ol_params = build_params_from_function_type(
                        ft,
                        &param_names,
                        self.type_aliases(),
                        Some(owner_class),
                        &HashMap::new(),
                    );
                    OverloadSig {
                        type_params: Vec::new(),
                        params: ol_params,
                        return_type: crate::rbs::import::convert_imported_rbs_type(
                            &ft.return_type,
                            self.type_aliases(),
                            Some(owner_class),
                        ),
                        block: mt.block.as_ref().map(|block| HoverBlockSig {
                            params: build_params_from_function_type(
                                &block.function_type,
                                &[],
                                self.type_aliases(),
                                Some(owner_class),
                                &HashMap::new(),
                            ),
                            return_type: crate::rbs::import::convert_imported_rbs_type(
                                &block.function_type.return_type,
                                self.type_aliases(),
                                Some(owner_class),
                            ),
                            required: block.required,
                        }),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut sig = MethodSig {
            type_params: Vec::new(),
            name: method.name.to_string(),
            params,
            return_type,
            block,
            sorbet_modifier_comments: method.sorbet_modifier_comments.clone(),
            is_singleton: method.is_singleton,
            rbs_annotated: method.rbs_annotated,
            origin: method.origin,
            overloads,
            loc: method.loc,
            is_private: false,
        };
        // when rendering, collapse `instance` down to the owner's instance (a separate path from call-site substitution).
        Self::resolve_instance_type_in_sig(&mut sig, owner_class);
        sig
    }

    /// `replace_instance_type` is an identity deep clone for a signature with no `instance`
    /// in it, which is the overwhelming majority, so scan first and rewrite nothing.
    fn sig_contains_instance_type(sig: &MethodSig) -> bool {
        let block_has_instance = |block: &HoverBlockSig| {
            block.return_type.contains_instance_type()
                || block
                    .params
                    .iter()
                    .any(|param| param.param_type.contains_instance_type())
        };
        sig.return_type.contains_instance_type()
            || sig
                .params
                .iter()
                .any(|param| param.param_type.contains_instance_type())
            || sig.block.as_ref().is_some_and(block_has_instance)
            || sig.overloads.iter().any(|overload| {
                overload.return_type.contains_instance_type()
                    || overload
                        .params
                        .iter()
                        .any(|param| param.param_type.contains_instance_type())
                    || overload.block.as_ref().is_some_and(block_has_instance)
            })
    }

    fn resolve_instance_type_in_sig(sig: &mut MethodSig, owner_class: &str) {
        if !Self::sig_contains_instance_type(sig) {
            return;
        }
        let owner_instance = Type::Class(Sym::new(owner_class));
        let resolve_block = |block: &mut HoverBlockSig| {
            for param in &mut block.params {
                param.param_type = param.param_type.replace_instance_type(&owner_instance);
            }
            block.return_type = block.return_type.replace_instance_type(&owner_instance);
        };
        sig.return_type = sig.return_type.replace_instance_type(&owner_instance);
        for param in &mut sig.params {
            param.param_type = param.param_type.replace_instance_type(&owner_instance);
        }
        if let Some(block) = sig.block.as_mut() {
            resolve_block(block);
        }
        for overload in &mut sig.overloads {
            overload.return_type = overload.return_type.replace_instance_type(&owner_instance);
            for param in &mut overload.params {
                param.param_type = param.param_type.replace_instance_type(&owner_instance);
            }
            if let Some(block) = overload.block.as_mut() {
                resolve_block(block);
            }
        }
    }

    fn resolve_method_block(
        &self,
        owner_class: &str,
        method: &MethodDef,
        method_params: &[Param],
    ) -> Option<HoverBlockSig> {
        let has_explicit_block_param = method
            .param_infos
            .iter()
            .any(|param| param.kind == ParamKind::Block);
        if let Some(meta) =
            self.lookup_method_block_meta(owner_class, &method.name, method.is_singleton)
            && let Some((forwarded_name, forwarded_singleton)) = &meta.forwarded_block
            && let Some(target) =
                self.lookup_method_def(owner_class, forwarded_name, *forwarded_singleton)
        {
            let target_params = self.resolve_params(owner_class, target);
            return self.resolve_method_block(owner_class, target, &target_params);
        }

        if let Some(meta) =
            self.lookup_method_block_meta(owner_class, &method.name, method.is_singleton)
            && (!meta.yield_param_types.is_empty()
                || meta.return_type.is_some()
                || (meta.yield_requires_block.is_some() && !has_explicit_block_param))
        {
            let block_return_type =
                self.resolve_block_return_type(owner_class, &method.name, method.is_singleton);
            let block_return_type = if matches!(
                block_return_type,
                Type::MethodReturnRef(..) | Type::BlockCallRef(..)
            ) {
                self.resolve_deferred_refs_for_context(
                    owner_class,
                    method.is_singleton,
                    &block_return_type,
                )
            } else {
                block_return_type
            };
            let params = meta
                .yield_param_types
                .iter()
                .enumerate()
                .map(|(idx, ty)| {
                    // A yielded element of a parameter reads the parameter's resolved type first.
                    let ty = if Self::type_contains_param_ref_static(ty) {
                        self.resolve_param_refs_from_resolved(ty, method_params)
                    } else {
                        ty.clone()
                    };
                    let ty = self.resolve_deferred_refs_for_context_owned(
                        owner_class,
                        method.is_singleton,
                        ty,
                    );
                    Param {
                        name: format!("arg{idx}"),
                        param_type: self.resolve_param_refs_from_resolved(&ty, method_params),
                        kind: ParamKind::Required,
                    }
                })
                .collect();
            let declared_required = method
                .rbs_method_types
                .iter()
                .find_map(|method_type| method_type.block.as_ref().map(|block| block.required));
            let inferred_required = if self.method_call_has_user_source_definition(
                owner_class,
                "block_given?",
                method.is_singleton,
            ) {
                None
            } else {
                meta.yield_requires_block
            };
            let required = declared_required.or(inferred_required).unwrap_or(true);
            return Some(HoverBlockSig {
                params,
                return_type: block_return_type,
                required,
            });
        }

        method.rbs_method_types.first().and_then(|method_type| {
            method_type.block.as_ref().map(|block| HoverBlockSig {
                params: build_params_from_function_type(
                    &block.function_type,
                    &[],
                    self.type_aliases(),
                    Some(owner_class),
                    &HashMap::new(),
                ),
                return_type: crate::rbs::import::convert_imported_rbs_type(
                    &block.function_type.return_type,
                    self.type_aliases(),
                    Some(owner_class),
                ),
                required: block.required,
            })
        })
    }

    pub(super) fn resolve_block_return_type(
        &self,
        class_name: &str,
        method_name: &str,
        method_is_singleton: bool,
    ) -> Type {
        if let Some(meta) =
            self.lookup_method_block_meta(class_name, method_name, method_is_singleton)
            && let Some(return_type) = &meta.return_type
        {
            return return_type.clone();
        }
        let mut types = Vec::new();
        if let Some(data) = self.class_data.get(class_name) {
            for call_site in &data.call_sites {
                if call_site.method_name.as_ref() == method_name
                    && call_site.method_is_singleton == method_is_singleton
                    && let Some(block) = &call_site.block
                {
                    Type::merge_into_vec(
                        &mut types,
                        self.block_return_evidence(&block.return_type),
                    );
                }
            }
        }
        if types.is_empty() {
            Type::Untyped
        } else {
            Type::from_type_vec(types)
        }
    }

    pub(super) fn resolve_block_return_refs(
        &self,
        owner_class: &str,
        method: &MethodDef,
        ty: &Type,
    ) -> Type {
        Self::substitute_block_return_refs(ty, &|| {
            self.resolve_block_return_type(owner_class, &method.name, method.is_singleton)
        })
    }

    pub(super) fn substitute_block_return_refs(ty: &Type, block_return: &dyn Fn() -> Type) -> Type {
        match ty {
            Type::BlockReturnRef => block_return(),
            // The block of a nested call is written where this method's block is in scope.
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(Self::substitute_block_return_refs(block, block_return)),
            ),
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::resolve_safe_navigation(receiver, result, |part| {
                    Self::substitute_block_return_refs(part, block_return)
                })
            }
            Type::Union(parts) => {
                let resolved: Vec<Type> = parts
                    .iter()
                    .map(|part| Self::substitute_block_return_refs(part, block_return))
                    .collect();
                if Type::is_short_circuit_array_shape_union(ty) {
                    Type::from_type_vec_preserve_short_circuit_array_shape(resolved)
                } else {
                    Type::from_type_vec_preserve_untyped(resolved)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| Self::substitute_block_return_refs(part, block_return))
                    .collect(),
            ),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(
                Self::substitute_block_return_refs(inner, block_return),
            ))),
            Type::Hash(Some(key), Some(value)) => Type::Hash(
                Some(Box::new(Self::substitute_block_return_refs(
                    key,
                    block_return,
                ))),
                Some(Box::new(Self::substitute_block_return_refs(
                    value,
                    block_return,
                ))),
            ),
            Type::Hash(Some(key), None) => Type::Hash(
                Some(Box::new(Self::substitute_block_return_refs(
                    key,
                    block_return,
                ))),
                None,
            ),
            Type::Hash(None, Some(value)) => Type::Hash(
                None,
                Some(Box::new(Self::substitute_block_return_refs(
                    value,
                    block_return,
                ))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: Self::substitute_block_return_refs(&field.value, block_return),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|elem| Self::substitute_block_return_refs(elem, block_return))
                    .collect(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(|return_type| {
                Self::substitute_block_return_refs(return_type, block_return)
            }))),
            _ => ty.clone(),
        }
    }
}

fn build_params_from_function_type(
    ft: &rbs_ir::FunctionType,
    fallback_param_names: &[String],
    type_aliases: &HashMap<String, Type>,
    current_scope: Option<&str>,
    type_bindings: &HashMap<String, Type>,
) -> Vec<Param> {
    let convert_imported_rbs_type = |ty: &rbs_ir::RbsType, aliases, scope| {
        crate::rbs::import::convert_imported_rbs_type_with_bindings(
            ty,
            aliases,
            scope,
            type_bindings,
        )
    };

    let mut params = Vec::new();
    let mut idx = 0;
    for p in &ft.required_positionals {
        let name = p
            .name
            .map(String::from)
            .or_else(|| fallback_param_names.get(idx).cloned())
            .unwrap_or_else(|| format!("arg{idx}"));
        params.push(Param {
            name,
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::Required,
        });
        idx += 1;
    }
    for p in &ft.optional_positionals {
        let name = p
            .name
            .map(String::from)
            .or_else(|| fallback_param_names.get(idx).cloned())
            .unwrap_or_else(|| format!("arg{idx}"));
        params.push(Param {
            name,
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::Optional,
        });
        idx += 1;
    }
    if let Some(ref p) = ft.rest_positionals {
        let name = p
            .name
            .map(String::from)
            .or_else(|| fallback_param_names.get(idx).cloned())
            .unwrap_or_else(|| format!("arg{idx}"));
        params.push(Param {
            name,
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::Rest,
        });
        idx += 1;
    }
    for p in &ft.trailing_positionals {
        let name = p
            .name
            .map(String::from)
            .or_else(|| fallback_param_names.get(idx).cloned())
            .unwrap_or_else(|| format!("arg{idx}"));
        params.push(Param {
            name,
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::Required,
        });
        idx += 1;
    }
    for (kw_name, p) in &ft.required_keywords {
        params.push(Param {
            name: kw_name.to_string(),
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::KeywordRequired,
        });
    }
    for (kw_name, p) in &ft.optional_keywords {
        params.push(Param {
            name: kw_name.to_string(),
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::KeywordOptional,
        });
    }
    if let Some(ref p) = ft.rest_keywords {
        let name = p
            .name
            .map(String::from)
            .unwrap_or_else(|| format!("arg{idx}"));
        params.push(Param {
            name,
            param_type: convert_imported_rbs_type(&p.type_, type_aliases, current_scope),
            kind: ParamKind::DoubleRest,
        });
    }
    params
}

/// Replaces the bare uses of the bound parameters with their type parameters. A deferred
/// reference such as `x.name` keeps its parameter, so the call still resolves with callers' types.
/// Type parameter names that hint at their parameters: the capitalized initial, or for
/// parameters sharing an initial, the shortest prefix (or the initials of snake_case parts) that
/// tells them apart, and a number when nothing does. Names taken by the class's own type
/// parameters get a number too.
fn type_param_names(bases: &[&str], reserved: &[String]) -> Vec<String> {
    let letters = |base: &str| -> Vec<char> {
        base.chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .skip_while(|ch| !ch.is_ascii_alphabetic())
            .collect()
    };
    let capitalize = |chars: &[char]| -> String {
        chars
            .iter()
            .enumerate()
            .map(|(index, ch)| {
                if index == 0 {
                    ch.to_ascii_uppercase()
                } else {
                    ch.to_ascii_lowercase()
                }
            })
            .collect()
    };
    let words: Vec<Vec<char>> = bases.iter().map(|base| letters(base)).collect();
    let initial = |index: usize| -> String {
        words[index]
            .first()
            .map_or_else(|| "T".to_string(), |ch| ch.to_ascii_uppercase().to_string())
    };
    let mut names: Vec<String> = (0..bases.len()).map(initial).collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for index in 0..bases.len() {
        match groups
            .iter_mut()
            .find(|group| names[group[0]] == names[index])
        {
            Some(group) => group.push(index),
            None => groups.push(vec![index]),
        }
    }
    let distinct = |candidates: &[String]| {
        candidates
            .iter()
            .enumerate()
            .all(|(index, name)| !candidates[..index].contains(name))
    };
    for group in groups.iter().filter(|group| group.len() > 1) {
        let prefixes = (2..=3).find_map(|length| {
            let candidates: Vec<String> = group
                .iter()
                .map(|&index| capitalize(&words[index][..length.min(words[index].len())]))
                .collect();
            distinct(&candidates).then_some(candidates)
        });
        let acronyms = || {
            let candidates: Vec<String> = group
                .iter()
                .map(|&index| {
                    bases[index]
                        .split('_')
                        .filter_map(|part| letters(part).first().map(char::to_ascii_uppercase))
                        .collect()
                })
                .collect();
            distinct(&candidates).then_some(candidates)
        };
        let chosen = prefixes.or_else(acronyms).unwrap_or_else(|| {
            group
                .iter()
                .enumerate()
                .map(|(number, &index)| format!("{}{}", names[index], number + 1))
                .collect()
        });
        for (&index, name) in group.iter().zip(chosen) {
            names[index] = name;
        }
    }
    for index in 0..names.len() {
        if reserved.contains(&names[index]) || names[..index].contains(&names[index]) {
            let base = names[index].clone();
            names[index] = (1..)
                .map(|number| format!("{base}{number}"))
                .find(|name| !reserved.contains(name) && !names.contains(name))
                .expect("an unused numbered name exists");
        }
    }
    names
}

/// The `ParamRef` slot that stands for the result of calling proc parameter `position`, so
/// it binds to a type parameter like a parameter does.
fn proc_result_slot(position: usize) -> usize {
    usize::MAX / 2 + position
}

/// Replaces `f.call(...)` results on the given proc parameters with their result slots.
fn proc_call_results_as_slots(ty: &Type, positions: &[usize]) -> Type {
    if positions.is_empty() {
        return ty.clone();
    }
    let recurse = |ty: &Type| proc_call_results_as_slots(ty, positions);
    match ty {
        Type::ReceiverMethodRef(receiver, method)
            if method.as_str() == "call"
                && matches!(receiver.as_ref(), Type::ParamRef(index) if positions.contains(index)) =>
        {
            let Type::ParamRef(index) = receiver.as_ref() else {
                unreachable!("checked in the guard");
            };
            Type::ParamRef(proc_result_slot(*index))
        }
        Type::Union(types) => Type::Union(types.iter().map(recurse).collect()),
        Type::Tuple(types) => Type::Tuple(types.iter().map(recurse).collect()),
        Type::Array(Some(inner)) => Type::Array(Some(Box::new(recurse(inner)))),
        Type::Hash(key, value) => Type::Hash(
            key.as_deref().map(|key| Box::new(recurse(key))),
            value.as_deref().map(|value| Box::new(recurse(value))),
        ),
        Type::Record(fields) => Type::Record(
            fields
                .iter()
                .map(|field| RecordField {
                    value: recurse(&field.value),
                    ..field.clone()
                })
                .collect(),
        ),
        Type::Generic { base, args } => Type::Generic {
            base: *base,
            args: args.iter().map(recurse).collect(),
        },
        _ => ty.clone(),
    }
}

fn substitute_bare_param_refs(ty: &Type, bindings: &HashMap<usize, Sym>) -> Type {
    let recurse = |ty: &Type| substitute_bare_param_refs(ty, bindings);
    match ty {
        Type::ParamRef(index) => bindings
            .get(index)
            .map_or_else(|| ty.clone(), |name| Type::Class(*name)),
        Type::Union(types) => Type::Union(types.iter().map(recurse).collect()),
        Type::Intersection(types) => Type::Intersection(types.iter().map(recurse).collect()),
        Type::Tuple(types) => Type::Tuple(types.iter().map(recurse).collect()),
        Type::Array(Some(inner)) => Type::Array(Some(Box::new(recurse(inner)))),
        Type::Hash(key, value) => Type::Hash(
            key.as_deref().map(|key| Box::new(recurse(key))),
            value.as_deref().map(|value| Box::new(recurse(value))),
        ),
        Type::Record(fields) => Type::Record(
            fields
                .iter()
                .map(|field| RecordField {
                    value: recurse(&field.value),
                    ..field.clone()
                })
                .collect(),
        ),
        Type::Generic { base, args } => Type::Generic {
            base: *base,
            args: args.iter().map(recurse).collect(),
        },
        _ => ty.clone(),
    }
}

/// Whether `name` shows in the rendered type; a union with an `untyped` member renders as
/// `untyped` and so shows nothing.
fn type_mentions_class(ty: &Type, name: &str) -> bool {
    let recurse = |ty: &Type| type_mentions_class(ty, name);
    if ty.to_string() == "untyped" {
        return false;
    }
    match ty {
        Type::Class(class) => class.as_str() == name,
        Type::Union(types) | Type::Intersection(types) | Type::Tuple(types) => {
            types.iter().any(recurse)
        }
        Type::Array(Some(inner)) => recurse(inner),
        Type::Hash(key, value) => {
            key.as_deref().is_some_and(recurse) || value.as_deref().is_some_and(recurse)
        }
        Type::Record(fields) => fields.iter().any(|field| recurse(&field.value)),
        Type::Generic { args, .. } => args.iter().any(recurse),
        Type::Proc(proc_type) => recurse(&proc_type.return_type),
        _ => false,
    }
}

/// Builds the rendered return from the resolved one, putting a type parameter where the body
/// returns a bound parameter. A part whose shape differs between the two is resolved from the
/// body's form instead.
fn graft_type_params(
    body_form: &Type,
    resolved: &Type,
    bindings: &HashMap<usize, Sym>,
    block_return: Option<Sym>,
    resolve_part: &dyn Fn(&Type) -> Type,
) -> Type {
    let mentions_block = block_return.is_some() && mentions_block_return(body_form);
    if !mentions_bound_param(body_form, bindings) && !mentions_block {
        return resolved.clone();
    }
    let graft = |body_form: &Type, resolved: &Type| {
        graft_type_params(body_form, resolved, bindings, block_return, resolve_part)
    };
    match (body_form, resolved) {
        (Type::ParamRef(index), _) if bindings.contains_key(index) => Type::Class(bindings[index]),
        (Type::BlockReturnRef, _) => match block_return {
            Some(name) => Type::Class(name),
            None => resolve_part(body_form),
        },
        // An arm that is the block value or a bound parameter takes its type parameter. Any
        // other arm keeps its resolved counterpart, or resolves from the body's form.
        (Type::Union(body_parts), _) => {
            let resolved_parts: &[Type] = match resolved {
                Type::Union(parts) => parts,
                other => std::slice::from_ref(other),
            };
            Type::from_type_vec_preserve_untyped(
                body_parts
                    .iter()
                    .map(|part| match part {
                        Type::ParamRef(index) if bindings.contains_key(index) => {
                            Type::Class(bindings[index])
                        }
                        Type::BlockReturnRef if block_return.is_some() => {
                            Type::Class(block_return.expect("checked in the guard"))
                        }
                        part => resolved_parts
                            .iter()
                            .find(|resolved_part| same_shape(part, resolved_part))
                            .map_or_else(
                                || resolve_part(part),
                                |resolved_part| graft(part, resolved_part),
                            ),
                    })
                    .collect(),
            )
        }
        (Type::Tuple(body_parts), Type::Tuple(parts)) if body_parts.len() == parts.len() => {
            Type::Tuple(
                body_parts
                    .iter()
                    .zip(parts)
                    .map(|(body_part, part)| graft(body_part, part))
                    .collect(),
            )
        }
        (Type::Array(Some(body_inner)), Type::Array(Some(inner))) => {
            Type::Array(Some(Box::new(graft(body_inner, inner))))
        }
        (Type::Hash(Some(body_key), Some(body_value)), Type::Hash(Some(key), Some(value))) => {
            Type::Hash(
                Some(Box::new(graft(body_key, key))),
                Some(Box::new(graft(body_value, value))),
            )
        }
        (Type::Record(body_fields), Type::Record(fields))
            if body_fields.len() == fields.len()
                && body_fields
                    .iter()
                    .zip(fields)
                    .all(|(body_field, field)| body_field.key == field.key) =>
        {
            Type::Record(
                body_fields
                    .iter()
                    .zip(fields)
                    .map(|(body_field, field)| RecordField {
                        value: graft(&body_field.value, &field.value),
                        ..field.clone()
                    })
                    .collect(),
            )
        }
        _ => resolve_part(body_form),
    }
}

/// Whether a body arm and a resolved arm are the same kind of type, so the resolved one can
/// stand for it.
fn same_shape(body_form: &Type, resolved: &Type) -> bool {
    match (body_form, resolved) {
        (Type::Generic { base, .. }, Type::Generic { base: other, .. }) => base == other,
        (Type::Class(name), Type::Class(other)) => name == other,
        (Type::Tuple(parts), Type::Tuple(others)) => parts.len() == others.len(),
        (Type::Record(fields), Type::Record(others)) => {
            fields.len() == others.len()
                && fields
                    .iter()
                    .zip(others)
                    .all(|(field, other)| field.key == other.key)
        }
        (Type::Array(_), Type::Array(_)) | (Type::Hash(..), Type::Hash(..)) => true,
        (Type::Nil, Type::Nil) => true,
        _ => false,
    }
}

/// Whether the body's return includes its block's value in a place a type parameter can take.
pub(super) fn mentions_block_return(ty: &Type) -> bool {
    match ty {
        Type::BlockReturnRef => true,
        Type::Union(types) | Type::Tuple(types) => types.iter().any(mentions_block_return),
        Type::Array(Some(inner)) => mentions_block_return(inner),
        Type::Record(fields) => fields
            .iter()
            .any(|field| mentions_block_return(&field.value)),
        _ => false,
    }
}

fn mentions_bound_param(ty: &Type, bindings: &HashMap<usize, Sym>) -> bool {
    let recurse = |ty: &Type| mentions_bound_param(ty, bindings);
    match ty {
        Type::ParamRef(index) => bindings.contains_key(index),
        Type::Union(types) | Type::Intersection(types) | Type::Tuple(types) => {
            types.iter().any(recurse)
        }
        Type::Array(Some(inner)) => recurse(inner),
        Type::Hash(key, value) => {
            key.as_deref().is_some_and(recurse) || value.as_deref().is_some_and(recurse)
        }
        Type::Record(fields) => fields.iter().any(|field| recurse(&field.value)),
        Type::Generic { args, .. } => args.iter().any(recurse),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MethodOrigin;

    #[test]
    fn type_param_names_follow_parameter_names() {
        let names = |bases: &[&str], reserved: &[&str]| {
            let reserved: Vec<String> = reserved.iter().map(|name| name.to_string()).collect();
            type_param_names(bases, &reserved)
        };
        assert_eq!(names(&["details", "errors"], &[]), ["D", "E"]);
        assert_eq!(names(&["details", "data"], &[]), ["De", "Da"]);
        assert_eq!(names(&["user_id", "user_name"], &[]), ["UI", "UN"]);
        assert_eq!(names(&["row", "return"], &[]), ["Ro", "Re"]);
        assert_eq!(names(&["_x", "a", "aa_a"], &[]), ["X", "A", "Aa"]);
        assert_eq!(names(&["item", "id"], &["I"]), ["It", "Id"]);
        assert_eq!(names(&["elem"], &["E"]), ["E1"]);
        assert_eq!(names(&["_"], &[]), ["T"]);
    }

    fn method_def(
        name: &str,
        return_type: Type,
        is_singleton: bool,
        rbs_file_source: bool,
    ) -> MethodDef {
        MethodDef {
            name: Sym::new(name),
            param_infos: Vec::new(),
            raw_return_type: return_type,
            sorbet_modifier_comments: Vec::new(),
            rbs_annotated: false,
            origin: if rbs_file_source {
                MethodOrigin::RbsFile
            } else {
                MethodOrigin::RubySource
            },
            attr_ivar: None,
            is_singleton,
            rbs_method_types: Arc::new(Vec::new()),
            extra_overloads: Vec::new(),
            loc: None,
        }
    }

    #[test]
    fn external_instance_signature_does_not_widen_same_named_singleton_method() {
        let mut registry = TypeRegistry::new();
        registry.add_method_def("String", method_def("===", Type::Bool, false, true));
        registry.add_method_def("String", method_def("===", Type::True, true, false));

        let class = registry.class_data.get("String").expect("String class");
        let methods = registry.build_method_sigs_for_class("String", class);
        let instance = methods
            .iter()
            .find(|method| method.name == "===" && !method.is_singleton)
            .expect("instance ===");
        let singleton = methods
            .iter()
            .find(|method| method.name == "===" && method.is_singleton)
            .expect("singleton ===");

        assert_eq!(instance.return_type, Type::Bool);
        assert_eq!(singleton.return_type, Type::True);
    }

    fn top_level_alias_kind(registry: &TypeRegistry, name: &str) -> Option<NamespaceAliasKind> {
        registry
            .build_output_top_level_constants()
            .into_iter()
            .find(|constant| constant.name == name)
            .expect("constant")
            .alias_kind
    }

    fn set_alias(registry: &mut TypeRegistry, name: &str, target: &str, alias: ConstantAlias) {
        let ty = Type::Singleton(Sym::new(target));
        registry.set_constant_entry("Object", name, ty, None, None, alias);
    }

    #[test]
    fn namespace_alias_kind_prefers_output_declaration_over_recorded_kind() {
        let mut registry = TypeRegistry::new();
        registry.set_is_module("Target", true);
        let recorded = ConstantAlias::NamespaceOf(NamespaceAliasKind::Class);
        set_alias(&mut registry, "A", "Target", recorded);
        set_alias(&mut registry, "Ext", "External", recorded);
        set_alias(
            &mut registry,
            "Unknown",
            "External",
            ConstantAlias::Namespace,
        );
        set_alias(&mut registry, "Value", "Target", ConstantAlias::None);

        assert_eq!(
            top_level_alias_kind(&registry, "A"),
            Some(NamespaceAliasKind::Module)
        );
        assert_eq!(
            top_level_alias_kind(&registry, "Ext"),
            Some(NamespaceAliasKind::Class)
        );
        assert_eq!(top_level_alias_kind(&registry, "Unknown"), None);
        assert_eq!(top_level_alias_kind(&registry, "Value"), None);
    }
}
