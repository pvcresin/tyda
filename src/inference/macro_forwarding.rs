//! Which parameters a class method passes on to another receiverless call, as macros do
//! (`def mount_file(uploader, field: :file) = mount_uploader(field, uploader)`).

use ruby_prism::{Node, Visit};

use super::method_surface::{
    dispatched_method_name, is_method_defining_call, mixin_argument_offset,
};
use super::plugins::{class_body_dsl_defines_no_accessor, macro_replaces_accessor};
use crate::registry::{ForwardedParam, MacroArg, ParamInfo};
use crate::types::Sym;

/// What a call does with the names passed to it.
enum CalleeKind {
    DefinesAccessor,
    /// A known library call that defines no accessor, unless source defines the name.
    Library(Sym),
    Other(Sym),
}

fn callee_kind(name: &str) -> CalleeKind {
    if is_method_defining_call(name) || macro_replaces_accessor(name) {
        CalleeKind::DefinesAccessor
    } else if class_body_dsl_defines_no_accessor(name) {
        CalleeKind::Library(Sym::new(name))
    } else {
        CalleeKind::Other(Sym::new(name))
    }
}

struct ForwardedParams<'p> {
    params: &'p [ParamInfo],
    forwarded: Vec<ForwardedParam>,
}

impl ForwardedParams<'_> {
    /// Collects the parameters `node` passes as an argument, with the positional index it
    /// binds (`None` once unknown).
    fn read_params(
        &self,
        node: &Node<'_>,
        position: Option<u16>,
        out: &mut Vec<(usize, Option<u16>)>,
    ) {
        let read = match node {
            Node::SplatNode { .. } => node
                .as_splat_node()
                .and_then(|splat| splat.expression())
                .and_then(|inner| inner.as_local_variable_read_node()),
            _ => node.as_local_variable_read_node(),
        };
        let Some(read) = read else {
            if let Some(hash) = node.as_keyword_hash_node() {
                for element in hash.elements().iter() {
                    if let Some(pair) = element.as_assoc_node() {
                        self.read_params(&pair.value(), None, out);
                    }
                }
            }
            return;
        };
        let name = read.name();
        if let Some(index) = self
            .params
            .iter()
            .position(|param| param.name.as_bytes() == name.as_slice())
            && !out.contains(&(index, position))
        {
            out.push((index, position));
        }
    }

    fn note_passed(&mut self, param: &ParamInfo, callee: &CalleeKind, position: Option<u16>) {
        let entry = match self
            .forwarded
            .iter()
            .position(|forwarded| forwarded.name.as_str() == param.name)
        {
            Some(index) => self.forwarded.get_mut(index),
            None => {
                self.forwarded.push(ForwardedParam {
                    name: Sym::new(&param.name),
                    defines_accessor: false,
                    callees: Vec::new(),
                    library_callees: Vec::new(),
                });
                self.forwarded.last_mut()
            }
        };
        let Some(entry) = entry else {
            return;
        };
        let (list, callee) = match callee {
            CalleeKind::DefinesAccessor => {
                entry.defines_accessor = true;
                return;
            }
            CalleeKind::Library(callee) => (&mut entry.library_callees, callee),
            CalleeKind::Other(callee) => (&mut entry.callees, callee),
        };
        let arg = (*callee, position);
        if !list.contains(&arg) {
            list.push(arg);
        }
    }
}

/// The positional index each argument of `call` binds, after the `skipped` leading ones (the
/// method name `send` takes). A splat makes it and every later argument unknown; a keyword
/// hash is not positional.
fn argument_positions<'pr>(
    call: &ruby_prism::CallNode<'pr>,
    skipped: usize,
) -> Vec<(Node<'pr>, Option<u16>)> {
    let Some(arguments) = call.arguments() else {
        return Vec::new();
    };
    let mut after_splat = false;
    arguments
        .arguments()
        .iter()
        .enumerate()
        .map(|(index, argument)| {
            after_splat |= matches!(argument, Node::SplatNode { .. });
            let position = (!after_splat && !matches!(argument, Node::KeywordHashNode { .. }))
                .then(|| index.checked_sub(skipped))
                .flatten()
                .and_then(|index| u16::try_from(index).ok());
            (argument, position)
        })
        .collect()
}

/// The literal symbol arguments of a class-body call with the positional index each binds.
pub(super) fn positioned_symbol_args(call: &ruby_prism::CallNode<'_>) -> Vec<MacroArg> {
    argument_positions(call, 0)
        .into_iter()
        .filter_map(|(argument, position)| {
            let symbol = argument.as_symbol_node()?;
            Some((
                Sym::new(String::from_utf8_lossy(symbol.unescaped())),
                position,
            ))
        })
        .collect()
}

impl<'pr> Visit<'pr> for ForwardedParams<'_> {
    fn visit_def_node(&mut self, _node: &ruby_prism::DefNode<'pr>) {}
    fn visit_class_node(&mut self, _node: &ruby_prism::ClassNode<'pr>) {}
    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}
    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}

    fn visit_call_node(&mut self, node: &ruby_prism::CallNode<'pr>) {
        let receiverless = node
            .receiver()
            .is_none_or(|receiver| matches!(receiver, Node::SelfNode { .. }));
        if receiverless && node.arguments().is_some() {
            let name = String::from_utf8_lossy(node.name().as_slice());
            let dispatched = dispatched_method_name(node);
            let skipped = match &dispatched {
                Some(target) if *target != name => mixin_argument_offset(node),
                _ => 0,
            };
            let mut passed = Vec::new();
            for (argument, position) in argument_positions(node, skipped) {
                self.read_params(&argument, position, &mut passed);
            }
            if !passed.is_empty() {
                let callee = callee_kind(dispatched.as_deref().unwrap_or(&name));
                let params = self.params;
                for &(index, position) in &passed {
                    if let Some(param) = params.get(index) {
                        self.note_passed(param, &callee, position);
                    }
                }
            }
        }
        if matches!(
            node.name().as_slice(),
            b"define_method" | b"define_singleton_method"
        ) {
            // Like a `def` body, the block runs when the defined method is called.
            if let Some(receiver) = node.receiver() {
                self.visit(&receiver);
            }
            if let Some(arguments) = node.arguments() {
                self.visit_arguments_node(&arguments);
            }
            return;
        }
        ruby_prism::visit_call_node(self, node);
    }
}

/// The parameters of `def_node` its body passes as arguments to a receiverless call that may
/// define an accessor named by them.
pub(super) fn forwarded_macro_params(
    def_node: &ruby_prism::DefNode<'_>,
    params: &[ParamInfo],
) -> Vec<ForwardedParam> {
    let Some(body) = def_node.body() else {
        return Vec::new();
    };
    if params.is_empty() {
        return Vec::new();
    }
    let mut visitor = ForwardedParams {
        params,
        forwarded: Vec::new(),
    };
    visitor.visit(&body);
    visitor.forwarded.retain(|param| {
        param.defines_accessor || !param.callees.is_empty() || !param.library_callees.is_empty()
    });
    visitor.forwarded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ParamKind;

    fn forwarded_params(source: &str) -> Vec<ForwardedParam> {
        let parse_result = ruby_prism::parse(source.as_bytes());
        let program = parse_result.node();
        let statements = program
            .as_program_node()
            .expect("program")
            .statements()
            .body();
        let def_node = statements
            .iter()
            .next()
            .and_then(|node| node.as_def_node())
            .expect("def");
        let params: Vec<ParamInfo> = def_node
            .parameters()
            .map(|parameters| {
                let mut names: Vec<String> = parameters
                    .requireds()
                    .iter()
                    .chain(parameters.optionals().iter())
                    .chain(parameters.keywords().iter())
                    .filter_map(|param| {
                        let location = param.location();
                        let text = String::from_utf8_lossy(location.as_slice()).to_string();
                        text.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .next()
                            .map(str::to_string)
                    })
                    .collect();
                if let Some(rest) = parameters
                    .rest()
                    .and_then(|rest| rest.as_rest_parameter_node())
                    && let Some(name) = rest.name()
                {
                    names.push(String::from_utf8_lossy(name.as_slice()).to_string());
                }
                names
            })
            .unwrap_or_default()
            .into_iter()
            .map(|name| ParamInfo {
                name,
                kind: ParamKind::Required,
                default_type: None,
            })
            .collect();
        forwarded_macro_params(&def_node, &params)
    }

    fn forwarded(source: &str) -> Vec<String> {
        forwarded_params(source)
            .iter()
            .map(|param| param.name.as_str().to_string())
            .collect()
    }

    #[test]
    fn parameters_passed_to_another_macro_are_forwarded() {
        assert_eq!(
            forwarded(
                "def mount_file(uploader, field: :file)\n  mount_uploader(field, uploader)\nend\n"
            ),
            ["field", "uploader"]
        );
        assert_eq!(
            forwarded(
                "def secret(*names)\n  names.each { |n| self.attr_encrypted(n) }\n  define(*names)\nend\n"
            ),
            ["names"]
        );
    }

    #[test]
    fn stored_parameters_are_not_forwarded() {
        assert!(forwarded("def nullify_if_blank(*attributes)\n  self.attributes_to_nullify += attributes\nend\n").is_empty());
        assert!(forwarded("def track(name)\n  registry.add(name)\nend\n").is_empty());
    }

    #[test]
    fn library_calls_that_define_no_accessor_are_kept_apart() {
        let params = forwarded_params(
            "def sanitized(*attrs)\n  before_validation { attrs.each { |a| a } }\n  validates_each(*attrs) { |r, a, v| }\nend\n",
        );
        let [attrs] = params.as_slice() else {
            panic!("one forwarded param: {params:?}");
        };
        assert!(!attrs.defines_accessor && attrs.callees.is_empty());
        assert_eq!(attrs.library_callees, [(Sym::new("validates_each"), None)]);
    }

    #[test]
    fn forwarded_calls_record_the_argument_position() {
        let params = forwarded_params(
            "def writer(virtual, source)\n  reader(virtual, source)\n  helper(1, *virtual, source)\n  send(:other, source, key: virtual)\nend\n",
        );
        let [virtual_param, source] = params.as_slice() else {
            panic!("two forwarded params: {params:?}");
        };
        assert_eq!(
            virtual_param.callees,
            [
                (Sym::new("reader"), Some(0)),
                (Sym::new("helper"), None),
                (Sym::new("other"), None),
            ]
        );
        assert_eq!(
            source.callees,
            [
                (Sym::new("reader"), Some(1)),
                (Sym::new("helper"), None),
                (Sym::new("other"), Some(0)),
            ]
        );
    }

    #[test]
    fn calls_in_a_defined_method_body_are_not_forwarded() {
        assert_eq!(
            forwarded(
                "def reader(virtual, source)\n  define_method(virtual) { format(source) }\nend\n"
            ),
            ["virtual"]
        );
    }

    #[test]
    fn method_defining_calls_define_the_accessor() {
        let params = forwarded_params(
            "def wrap(name, other)\n  define_method(name) { |v| v }\n  helper(other)\nend\n",
        );
        let [name, other] = params.as_slice() else {
            panic!("two forwarded params: {params:?}");
        };
        assert!(name.defines_accessor && name.callees.is_empty());
        assert!(!other.defines_accessor);
        assert_eq!(other.callees, [(Sym::new("helper"), Some(0))]);
    }
}
