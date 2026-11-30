//! Counts how often each analysis safety guard fires (`TYDA_GUARD_STATS=1` prints them).

use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! guards {
    ($($variant:ident),+ $(,)?) => {
        #[derive(Clone, Copy)]
        #[repr(usize)]
        pub enum Guard {
            $($variant),+
        }

        const GUARD_NAMES: &[&str] = &[$(stringify!($variant)),+];
    };
}

guards! {
    InferNodeDepth,
    InferNodeFuel,
    ScopeMergeLocals,
    CorrelationLocals,
    CorrelatedWorlds,
    LoopFixpoint,
    TypeComplexity,
    TypeComplexityDepth,
    AncestorLoadDepth,
    LiteralVariants,
    LiteralStringBytes,
    DslBindings,
    RecordLiteralFields,
    BlockParamDepth,
    BlockSelfDepth,
    ReceiverRefDepth,
    DestructureRefDepth,
    StaticUnpackValues,
    ConstantAliasChain,
    PassIterations,
    GeneralRefDepth,
    FlowDepth,
    UnionCardinality,
    ParamTupleMerge,
    ResolveDepth,
    GlobalRefDepth,
    GlobalRefBudget,
    DeferredRefDepth,
    ReturnRoundBackstop,
    KeyRefinements,
    HubCallSites,
    ParamRoundBackstop,
    RegistryLoop,
}

static COUNTS: [AtomicU64; GUARD_NAMES.len()] = [const { AtomicU64::new(0) }; GUARD_NAMES.len()];

#[inline]
pub fn hit(guard: Guard) {
    COUNTS[guard as usize].fetch_add(1, Ordering::Relaxed);
}

pub fn report_if_requested() {
    if std::env::var_os("TYDA_GUARD_STATS").is_none() {
        return;
    }
    for (name, count) in GUARD_NAMES.iter().zip(&COUNTS) {
        let count = count.load(Ordering::Relaxed);
        if count > 0 {
            eprintln!("guard {name}: {count}");
        }
    }
}
