//! Statement flow: scopes, branches, loops, exits, and replays.

mod assignments;
mod block_params;
mod exits;
mod loops;
mod merge;
mod mutation;
mod replay;
mod rescue;
mod returns;
mod statement_writes;
mod statements;
mod static_conditions;
mod yields;

pub(in crate::inference) use returns::ValueUsedSelfCalls;
