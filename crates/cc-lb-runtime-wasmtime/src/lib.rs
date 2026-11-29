//! Wasmtime-backed plugin runtime.
//!
//! Registers slots per hook kind via [`WasmtimeRuntime::register_filter`]
//! / [`register_shape`][WasmtimeRuntime::register_shape], returning
//! the `Arc<LoadedPluginSlot>` callers store in their dynamic view.
//!
//! See `docs/rfc/0001-plugin-runtime-vnext.md`.
#![deny(unsafe_code)]

mod budget;
mod cache;
mod cell;
mod compiled_cache;
mod engine;
mod epoch;
mod error;
mod inspect;
mod metrics;
mod module;
pub mod policy;
mod probe;
mod slot;
#[cfg(test)]
mod tests;
mod wire_dispatch;

pub use cc_lb_plugin_wire::schema::HookKind;
pub use cell::{LoadedPluginSlot, PluginCell};
pub use engine::{HostState, HotEngineAllocationStrategy, HotEngineConfig, build_hot_engine};
pub use error::WasmtimeRuntimeError;
pub use inspect::{ModuleInspection, inspect_wasm, inspect_wasm_agnostic};
pub use module::{admit_wasm, admit_wasm_agnostic};
pub use slot::{RuntimeSlotKey, RuntimeSlotRole};
pub use wire_dispatch::WasmPluginWireDispatch;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use budget::StoreBudget;
use compiled_cache::CompiledModuleCache;
use parking_lot::RwLock;
use wasmtime::{Engine, Linker};

/// Wasmtime-backed plugin runtime.
pub struct WasmtimeRuntime {
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    config: Arc<HotEngineConfig>,
    store_budget: Arc<StoreBudget>,
    compiled_cache: Arc<CompiledModuleCache>,
    epoch_deadline_ticks: u64,
    slots: RwLock<HashMap<RuntimeSlotKey, Arc<LoadedPluginSlot>>>,
}

impl WasmtimeRuntime {
    pub const DEFAULT_EXECUTION_TIMEOUT: Duration =
        Duration::from_millis(epoch::DEFAULT_EXECUTION_TIMEOUT_MS);

    pub fn new(config: HotEngineConfig) -> Result<Self, WasmtimeRuntimeError> {
        Self::new_with_execution_timeout(config, Self::DEFAULT_EXECUTION_TIMEOUT)
    }

    pub fn new_with_execution_timeout(
        config: HotEngineConfig,
        execution_timeout: Duration,
    ) -> Result<Self, WasmtimeRuntimeError> {
        let engine = build_hot_engine(&config)?;
        let linker = Linker::new(&engine);
        let epoch_deadline_ticks = epoch::ticks_for_timeout(execution_timeout);
        Ok(Self {
            engine: Arc::new(engine),
            linker: Arc::new(linker),
            store_budget: Arc::new(StoreBudget::with_epoch_deadline_ticks(
                config.pool_total_core_instances,
                epoch_deadline_ticks,
            )),
            compiled_cache: Arc::new(CompiledModuleCache::production()),
            epoch_deadline_ticks,
            config: Arc::new(config),
            slots: RwLock::new(HashMap::new()),
        })
    }

    pub fn with_defaults() -> Result<Self, WasmtimeRuntimeError> {
        Self::new(HotEngineConfig::default())
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn config(&self) -> &HotEngineConfig {
        &self.config
    }

    /// Shareable handle to the effective runtime config. Adapters
    /// snapshot this at construction so per-call knob reads are just
    /// atomic pointer loads, no lock or lookup.
    pub fn config_arc(&self) -> Arc<HotEngineConfig> {
        Arc::clone(&self.config)
    }

    pub fn linker(&self) -> &Linker<HostState> {
        &self.linker
    }

    pub fn admit_wasm_agnostic(
        &self,
        wasm_bytes: &[u8],
    ) -> Result<ModuleInspection, WasmtimeRuntimeError> {
        let (_, inspection) = module::admit_wasm_agnostic_with_deadline(
            &self.engine,
            &self.linker,
            wasm_bytes,
            &self.config,
            self.epoch_deadline_ticks,
            Some(&self.compiled_cache),
        )?;
        Ok(inspection)
    }

    /// Register (or replace) a filter-hook slot.
    pub fn register_filter(
        &self,
        slot_key: RuntimeSlotKey,
        name: impl Into<String>,
        wasm_bytes: &[u8],
    ) -> Result<Arc<LoadedPluginSlot>, WasmtimeRuntimeError> {
        self.register(HookKind::Filter, slot_key, name, wasm_bytes)
    }

    /// Register (or replace) a shape-hook slot. The plugin module must declare
    /// and export at least one shape-owned hook: provider-qualified
    /// `cc_lb_shape_<provider>`, `cc_lb_transform_response_<provider>`,
    /// `cc_lb_transform_sse_event_<provider>`, or
    /// `cc_lb_transform_realtime_frame_<provider>` (and may additionally export
    /// `cc_lb_shape_envelope_gemini` alongside `cc_lb_shape_gemini`).
    pub fn register_shape(
        &self,
        slot_key: RuntimeSlotKey,
        name: impl Into<String>,
        wasm_bytes: &[u8],
    ) -> Result<Arc<LoadedPluginSlot>, WasmtimeRuntimeError> {
        self.register(HookKind::Shape, slot_key, name, wasm_bytes)
    }

    fn register(
        &self,
        kind: HookKind,
        slot_key: RuntimeSlotKey,
        name: impl Into<String>,
        wasm_bytes: &[u8],
    ) -> Result<Arc<LoadedPluginSlot>, WasmtimeRuntimeError> {
        let expected_role = match kind {
            HookKind::Filter => RuntimeSlotRole::Filter,
            HookKind::Shape => RuntimeSlotRole::Shape,
            _ => unreachable!("only filter and shape are registration roles"),
        };
        if slot_key.role != expected_role {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!("slot {slot_key:?} cannot be registered as {kind:?}"),
            });
        }

        let new_content_hash = module::compute_content_hash(&self.engine, &self.config, wasm_bytes);

        // Fast path: skip the compile entirely when the slot is
        // already registered with byte-identical content. This is the
        // common case during reconcile ticks — RFC-0001 gap-analysis
        // item #2. Only trades a cheap read-lock + hash compare.
        {
            let slots = self.slots.read();
            if let Some(existing) = slots.get(&slot_key)
                && existing.kind == kind
                && existing.current.load().content_hash == new_content_hash
            {
                return Ok(Arc::clone(existing));
            }
        }

        let name: String = name.into();
        let plugin_name: Arc<str> = Arc::from(name);
        let (instance_pre, inspection) = module::admit_wasm_with_deadline(
            &self.engine,
            &self.linker,
            kind,
            wasm_bytes,
            &self.config,
            self.epoch_deadline_ticks,
            Some(&self.compiled_cache),
        )?;
        let new_cell = PluginCell {
            instance_pre,
            metadata: inspection.metadata,
            memory_max_pages: self.config.memory_max_pages,
            store_budget: Arc::clone(&self.store_budget),
            content_hash: new_content_hash,
            plugin_name,
        };

        let mut slots = self.slots.write();
        // Re-check under the write lock: a concurrent register on the
        // same key could have raced ahead while we compiled. If that
        // register produced the same content_hash, keep its result and
        // discard the wasted compile.
        let slot = match slots.get(&slot_key) {
            Some(existing) => {
                if existing.kind != kind {
                    return Err(WasmtimeRuntimeError::ModuleRejected {
                        reason: format!(
                            "slot {slot_key:?} already registered as `{:?}`; cannot reuse for `{:?}`",
                            existing.kind, kind
                        ),
                    });
                }
                let prev = existing.current.load();
                if prev.content_hash == new_content_hash {
                    return Ok(Arc::clone(existing));
                }
                existing.current.store(Arc::new(new_cell));
                Arc::clone(existing)
            }
            None => {
                let slot = Arc::new(LoadedPluginSlot::new(kind, new_cell));
                slots.insert(slot_key.clone(), Arc::clone(&slot));
                slot
            }
        };
        Ok(slot)
    }

    /// Look up a slot by key.
    pub fn get_slot(&self, slot_key: &RuntimeSlotKey) -> Option<Arc<LoadedPluginSlot>> {
        self.slots.read().get(slot_key).map(Arc::clone)
    }

    /// Sweep the runtime map so only slots whose keys are in `keep`
    /// remain. Returns the keys that were evicted (for logging /
    /// metrics on the reconcile boundary).
    ///
    /// Callers MUST only invoke this AFTER a successful view swap so
    /// a partially-built reconcile pass does not tear down slots the
    /// active view still points at (RFC-0001 gap-analysis item #1,
    /// Oracle adversarial review — never update the "previous set"
    /// before the new view is authoritative).
    pub fn retain_slots(&self, keep: &HashSet<RuntimeSlotKey>) -> Vec<RuntimeSlotKey> {
        let (evicted_keys, removed) = {
            let mut slots = self.slots.write();
            let warm_content = slots
                .iter()
                .filter(|(key, _)| keep.contains(*key))
                .map(|(_, slot)| slot.current.load().content_hash)
                .collect();
            self.compiled_cache.retain_warm_content(warm_content);
            let orphan_keys: Vec<RuntimeSlotKey> = slots
                .keys()
                .filter(|k| !keep.contains(*k))
                .cloned()
                .collect();
            let removed: Vec<Arc<LoadedPluginSlot>> =
                orphan_keys.iter().filter_map(|k| slots.remove(k)).collect();
            (orphan_keys, removed)
        };
        for key in &evicted_keys {
            tracing::info!(
                target: "cc_lb_runtime_wasmtime::eviction",
                slot_key = ?key,
                "evicted orphan slot (retain_slots sweep)",
            );
        }
        drop(removed);
        evicted_keys
    }

    /// Publish current PoolingAllocator utilization as gauges.
    ///
    /// Reads `Engine::pooling_allocator_metrics` (wasmtime 46), which
    /// returns `None` when the engine was built with an on-demand
    /// allocator or the pooling allocator is unavailable — in that
    /// case we emit `0.0` so scrape stays healthy but flag with a
    /// single-shot debug log. Observation only: this method never
    /// rejects a register or fails a call — see RFC-0001 gap-analysis
    /// item #6, Oracle adversarial review "do not gate admin
    /// registers on transient pool utilization".
    pub fn publish_pool_metrics(&self) {
        metrics::publish_pool_metrics(&self.engine, &self.config);
    }
}
