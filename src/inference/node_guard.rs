//! Depth and fuel limits for recursive node inference.

thread_local! {
    static INFER_NODE_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static INFER_NODE_FUEL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static INFER_NODE_FUEL_BUDGET: std::cell::Cell<u64> =
        const { std::cell::Cell::new(DEFAULT_INFER_NODE_FUEL_BUDGET) };
}

/// Recursion depth cap for `infer_node_type*`. A conservative value that's safe even for the
/// smallest stack (wasm's ~1MiB linear stack); real code's expression nesting falls far short of this.
const MAX_INFER_NODE_DEPTH: u32 = 100;
const MIN_INFER_NODE_FUEL_BUDGET: u64 = 100_000;
const INFER_NODE_FUEL_PER_SOURCE_BYTE: u64 = 20;
const DEFAULT_INFER_NODE_FUEL_BUDGET: u64 = 1_500_000;

pub fn set_infer_node_fuel_budget(source_len: usize) {
    let budget =
        MIN_INFER_NODE_FUEL_BUDGET.max(source_len as u64 * INFER_NODE_FUEL_PER_SOURCE_BYTE);
    INFER_NODE_FUEL_BUDGET.with(|cell| cell.set(budget));
}

pub(super) struct InferNodeGuard;

impl InferNodeGuard {
    pub(super) fn enter() -> Option<Self> {
        let depth_ok = INFER_NODE_DEPTH.with(|depth| {
            let current = depth.get();
            if current == 0 {
                INFER_NODE_FUEL
                    .with(|fuel| fuel.set(INFER_NODE_FUEL_BUDGET.with(std::cell::Cell::get)));
            }
            if current >= MAX_INFER_NODE_DEPTH {
                crate::guard_stats::hit(crate::guard_stats::Guard::InferNodeDepth);
                return false;
            }
            depth.set(current + 1);
            true
        });
        if !depth_ok {
            return None;
        }
        let fuel_ok = INFER_NODE_FUEL.with(|fuel| {
            let remaining = fuel.get();
            if remaining == 0 {
                false
            } else {
                fuel.set(remaining - 1);
                true
            }
        });
        if !fuel_ok {
            crate::guard_stats::hit(crate::guard_stats::Guard::InferNodeFuel);
            INFER_NODE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
            return None;
        }
        Some(Self)
    }
}

impl Drop for InferNodeGuard {
    fn drop(&mut self) {
        INFER_NODE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}
