//! `self.class` in a module's instance method: the class of whichever object runs the method.

use super::*;

/// What `self.class` of a module instance is, read from one resolution context.
pub(super) enum ModuleSelfClass {
    /// The context is a class the method runs on.
    Receiver(Type),
    /// The context does not say which object runs the method; the classes that mix
    /// `module` in answer.
    MixedIn { module: Sym },
}

impl TypeRegistry {
    fn is_module_name(&self, name: &str) -> bool {
        self.class_data.get(name).is_some_and(|data| data.is_module)
    }

    fn is_class_name(&self, name: &str) -> bool {
        self.class_data
            .get(name)
            .is_some_and(|data| !data.is_module)
    }

    pub(super) fn has_instance_ancestor(&self, class_name: &str, ancestor: &str) -> bool {
        let mut chain = Vec::with_capacity(16);
        self.collect_ancestor_chain(class_name, false, &mut chain);
        chain.contains(&(ancestor, false))
    }

    fn has_singleton_ancestor(&self, class_name: &str, ancestor: &str) -> bool {
        let mut chain = Vec::with_capacity(16);
        self.collect_ancestor_chain(class_name, true, &mut chain);
        chain.contains(&(ancestor, false))
    }

    /// `self.class` of an instance of `module`, read while resolving in `context_class`.
    pub(super) fn module_self_class_in(&self, module: Sym, context_class: &str) -> ModuleSelfClass {
        if self.is_class_name(context_class) {
            if self.has_instance_ancestor(context_class, module.as_str()) {
                return ModuleSelfClass::Receiver(Type::Singleton(Sym::new(context_class)));
            }
            if self.has_singleton_ancestor(context_class, module.as_str()) {
                return ModuleSelfClass::Receiver(Type::Singleton(Sym::new("Class")));
            }
            return ModuleSelfClass::MixedIn { module };
        }
        // A module that mixes `module` in runs the method on its own includers only.
        let module = if self.is_module_name(context_class)
            && self.has_instance_ancestor(context_class, module.as_str())
        {
            Sym::new(context_class)
        } else {
            module
        };
        ModuleSelfClass::MixedIn { module }
    }

    /// `self.class` of an instance of `module` when no class is known to run the method: the
    /// class objects of everything that mixes the module in, or some `Class` (what
    /// `Kernel#class` declares) when nothing in the program does. `untyped` while the program
    /// is still being read, which is as long as there is no includer index.
    pub(super) fn module_self_class_of_mixers(&self, module: &str) -> Type {
        if self.tail().module_includer_index.is_none() {
            return Type::Untyped;
        }
        self.mixed_in_self_class(module)
            .unwrap_or_else(|| Type::Class(Sym::new("Class")))
    }

    /// The class objects of everything that mixes `module` in: a class that includes it (its
    /// subclasses are covered by it), and `Class` / `Module` for an object that extends it.
    /// `None` when nothing in the program mixes it in.
    fn mixed_in_self_class(&self, module: &str) -> Option<Type> {
        let mut classes: Vec<Type> = Vec::new();
        let mut visited: FxHashSet<&str> = FxHashSet::default();
        let mut queue: Vec<&str> = vec![module];
        while let Some(current) = queue.pop() {
            if !visited.insert(current) {
                continue;
            }
            for user in self.includers_of(current) {
                let Some((user_name, data)) = self.class_data.get_key_value(user.as_ref()) else {
                    continue;
                };
                let user_name = user_name.as_str();
                for mixin in &data.mixins {
                    if self.resolve_scoped_class_ref_borrow(user_name, mixin.module_name.as_ref())
                        != current
                    {
                        continue;
                    }
                    let class = match (&mixin.kind, data.is_module) {
                        (MixinKind::Extend, true) => Type::Singleton(Sym::new("Module")),
                        (MixinKind::Extend, false) => Type::Singleton(Sym::new("Class")),
                        (_, true) => {
                            queue.push(user_name);
                            continue;
                        }
                        (_, false) => Type::Singleton(Sym::new(user_name)),
                    };
                    if !classes.contains(&class) {
                        classes.push(class);
                    }
                }
            }
        }
        if classes.is_empty() {
            return None;
        }
        classes.sort();
        Some(Type::from_type_vec(classes))
    }

    /// A module method's body as `receiver_class` runs it: `self.class` is that class, and a
    /// self call the module cannot answer alone is answered by that class.
    pub(super) fn module_body_on_receiver(
        &self,
        body: &Type,
        module: Sym,
        receiver_class: Sym,
    ) -> Type {
        let recur = |ty: &Type| self.module_body_on_receiver(ty, module, receiver_class);
        match body {
            _ if body.module_self_class_owner().is_some_and(|of| {
                self.has_instance_ancestor(receiver_class.as_str(), of.as_str())
            }) =>
            {
                if self.is_module_name(receiver_class.as_str()) {
                    Type::module_self_class(receiver_class)
                } else {
                    Type::Singleton(receiver_class)
                }
            }
            Type::MethodReturnRef(ref_class, method)
                if *ref_class == module && !self.module_self_call_is_settled(module, *method) =>
            {
                Type::MethodReturnRef(receiver_class, *method)
            }
            Type::ReceiverMethodRef(receiver, method) => {
                Type::ReceiverMethodRef(Box::new(recur(receiver)), *method)
            }
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(recur).collect())
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::DeferredSafeNavigation(Box::new(recur(receiver)), Box::new(recur(result)))
            }
            Type::BlockCallRef(call, block) => {
                Type::BlockCallRef(Box::new(recur(call)), Box::new(recur(block)))
            }
            Type::TruthyProjection(inner) => Type::TruthyProjection(Box::new(recur(inner))),
            Type::FalsyProjection(inner) => Type::FalsyProjection(Box::new(recur(inner))),
            Type::NonNilProjection(inner) => Type::NonNilProjection(Box::new(recur(inner))),
            Type::OrWriteReader(inner) => Type::OrWriteReader(Box::new(recur(inner))),
            Type::SplatRef(inner) => Type::SplatRef(Box::new(recur(inner))),
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(recur(inner)))),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(recur))),
            Type::Tuple(_)
            | Type::Intersection(_)
            | Type::Generic { .. }
            | Type::Hash(..)
            | Type::Record(_) => body.map_children(recur),
            _ => body.clone(),
        }
    }

    /// Whether the module's own answer to a self call is a type that no longer waits on the
    /// object running it, so every class that mixes the module in reads the same answer.
    fn module_self_call_is_settled(&self, module: Sym, method: Sym) -> bool {
        self.lookup_argless_receiver_return(module.as_str(), method.as_str(), false)
            .is_some_and(|ret| !Self::type_needs_deferred_resolution(&ret))
    }

    /// The module and the receiver a module method's body is read for, when `receiver_class`
    /// (a class, or a module that mixes the owner in) reaches the method `owner` defines as an
    /// instance method of a module.
    pub(super) fn module_body_receiver(
        &self,
        owner: &str,
        owner_is_singleton: bool,
        receiver_class: &str,
    ) -> Option<(Sym, Sym)> {
        (!owner_is_singleton
            && owner != receiver_class
            && self.is_module_name(owner)
            && self.class_data.contains_key(receiver_class))
        .then(|| (Sym::new(owner), Sym::new(receiver_class)))
    }

    /// The return of `method_name` looked up on `receiver_class`, read for that class when a
    /// module defines the method.
    pub(super) fn module_return_on_receiver(
        &self,
        ret: Type,
        receiver_class: &str,
        method_name: &str,
        prefer_singleton: bool,
    ) -> Type {
        if prefer_singleton || !Self::type_needs_deferred_resolution(&ret) {
            return ret;
        }
        let Some((owner, owner_is_singleton)) =
            self.first_method_call_owner_cached(receiver_class, method_name, false)
        else {
            return ret;
        };
        match self.module_body_receiver(owner.as_ref(), owner_is_singleton, receiver_class) {
            Some((module, receiver)) if Self::body_reads_module_self(&ret, module) => {
                self.module_body_on_receiver(&ret, module, receiver)
            }
            _ => ret,
        }
    }

    /// Whether `ty` holds `self.class` of a module instance, which only the classes that mix
    /// the module in can answer.
    pub(crate) fn type_waits_on_module_self_class(ty: &Type) -> bool {
        Self::type_contains_matching(ty, &|leaf| leaf.module_self_class_owner().is_some())
    }

    /// Whether `module` defines `method_name` as a class method of every class that includes
    /// it: the singleton method of a concern, which the including class's class object also
    /// reaches.
    pub(crate) fn module_brings_class_method(&self, module: &str, method_name: &str) -> bool {
        self.resolve_method_call_owners(module, method_name, true)
            .first()
            .is_some_and(|(owner, owner_is_singleton)| {
                *owner_is_singleton && self.is_concern_module(owner)
            })
    }

    /// Whether a declared return says nothing that holds for every receiver: it is `untyped`,
    /// or it is written in terms of the receiver (`self`, `instance`).
    pub(crate) fn type_names_its_receiver_or_nothing(ret: &Type) -> bool {
        *ret == Type::Untyped
            || Self::type_contains_matching(ret, &|leaf| {
                matches!(leaf, Type::SelfType | Type::InstanceType)
            })
    }

    /// Whether a module method's body names the object that runs it.
    pub(super) fn body_reads_module_self(body: &Type, module: Sym) -> bool {
        Self::type_contains_matching(body, &|leaf| match leaf {
            Type::MethodReturnRef(ref_class, _) => *ref_class == module,
            _ => leaf.module_self_class_owner().is_some(),
        })
    }
}
