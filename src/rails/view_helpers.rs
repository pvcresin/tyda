//! View helper modules: Rails mixes every `*Helper` module into the view, an object the
//! program does not show.

/// Whether Rails mixes the module named `module_name` into the view.
pub fn is_view_helper(module_name: &str) -> bool {
    module_name.ends_with("Helper")
}

/// Whether the view answers `method_name` itself, with a result the controller method of the
/// same name does not share.
pub fn view_answers(method_name: &str) -> bool {
    method_name == "render"
}
