//! Migration statements that gems add, with the effect their documentation gives them.

use std::collections::BTreeSet;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GemEffect {
    /// Runs the block as written.
    RunBlock,
    /// The relation named by the first argument exists afterwards, with unknown columns.
    CreateRelation,
    /// The columns of the named relation may change.
    TaintRelation,
    /// The named relation no longer exists.
    DropRelation,
}

struct GemStatement {
    gem: &'static str,
    name: &'static str,
    effect: GemEffect,
    /// The name is generic enough that an app could define its own; trust it only when
    /// the app declares the gem.
    needs_gem: bool,
}

const GEM_STATEMENTS: &[GemStatement] = &[
    // strong_migrations: `safety_assured { ... }` only silences its checks.
    GemStatement {
        gem: "strong_migrations",
        name: "safety_assured",
        effect: GemEffect::RunBlock,
        needs_gem: false,
    },
    // scenic: views are relations whose columns come from a SQL file.
    GemStatement {
        gem: "scenic",
        name: "create_view",
        effect: GemEffect::CreateRelation,
        needs_gem: true,
    },
    GemStatement {
        gem: "scenic",
        name: "update_view",
        effect: GemEffect::TaintRelation,
        needs_gem: true,
    },
    GemStatement {
        gem: "scenic",
        name: "replace_view",
        effect: GemEffect::TaintRelation,
        needs_gem: true,
    },
    GemStatement {
        gem: "scenic",
        name: "drop_view",
        effect: GemEffect::DropRelation,
        needs_gem: true,
    },
];

/// The gem statements that apply to one project.
pub(super) struct GemStatements {
    gems: BTreeSet<String>,
    all: bool,
}

impl GemStatements {
    pub(super) fn detect(root: &Path) -> Self {
        GemStatements {
            gems: crate::project::detect_declared_gems(root),
            all: false,
        }
    }

    #[cfg(test)]
    pub(super) fn all() -> Self {
        GemStatements {
            gems: BTreeSet::new(),
            all: true,
        }
    }

    #[cfg(test)]
    pub(super) fn none() -> Self {
        GemStatements {
            gems: BTreeSet::new(),
            all: false,
        }
    }

    pub(super) fn effect(&self, name: &str) -> Option<GemEffect> {
        GEM_STATEMENTS
            .iter()
            .find(|statement| statement.name == name)
            .filter(|statement| {
                !statement.needs_gem || self.all || self.gems.contains(statement.gem)
            })
            .map(|statement| statement.effect)
    }
}
