use crate::{
    HotEngineAllocationStrategy, HotEngineConfig, RuntimeSlotKey, RuntimeSlotRole, WasmtimeRuntime,
};

#[test]
fn engine_build_only() {
    let rt = WasmtimeRuntime::with_defaults().expect("engine build");
    let _ = rt.engine();
    assert!(
        rt.get_slot(&RuntimeSlotKey::global(
            "nonexistent",
            RuntimeSlotRole::Filter
        ))
        .is_none()
    );
}

#[test]
fn pooling_engine_builds_when_selected() {
    let rt = WasmtimeRuntime::new(HotEngineConfig {
        allocation_strategy: HotEngineAllocationStrategy::Pooling,
        ..HotEngineConfig::default()
    })
    .expect("pooling engine build");

    let _ = rt.engine();
    assert!(
        rt.get_slot(&RuntimeSlotKey::global(
            "nonexistent",
            RuntimeSlotRole::Filter
        ))
        .is_none()
    );
}

#[test]
fn ticks_for_timeout_includes_partial_leading_tick() {
    use std::time::Duration;
    assert_eq!(crate::epoch::ticks_for_timeout(Duration::from_millis(1)), 2);
    assert_eq!(
        crate::epoch::ticks_for_timeout(Duration::from_millis(10)),
        2
    );
    assert_eq!(
        crate::epoch::ticks_for_timeout(Duration::from_millis(11)),
        3
    );
    assert_eq!(
        crate::epoch::ticks_for_timeout(Duration::from_millis(1_000)),
        crate::epoch::DEFAULT_EPOCH_DEADLINE_TICKS
    );
    assert_eq!(crate::epoch::DEFAULT_EPOCH_DEADLINE_TICKS, 101);
}

#[test]
fn is_pool_saturated_detects_direct_and_probe_wrapped_saturation() {
    use crate::WasmtimeRuntimeError;

    assert!(WasmtimeRuntimeError::PoolSaturated { resource: "pool" }.is_pool_saturated());
    assert!(
        WasmtimeRuntimeError::ProbeFailed {
            hook: "shape",
            reason: "plugin runtime saturated: pool limit reached".to_owned(),
        }
        .is_pool_saturated()
    );
    assert!(
        !WasmtimeRuntimeError::ProbeFailed {
            hook: "shape",
            reason: "guest trap during shape".to_owned(),
        }
        .is_pool_saturated()
    );
    assert!(
        !WasmtimeRuntimeError::ModuleRejected {
            reason: "bad wasm".to_owned(),
        }
        .is_pool_saturated()
    );
}

#[test]
fn is_epoch_interrupt_detects_trap_instantiate_and_probe_variants() {
    use crate::WasmtimeRuntimeError;

    assert!(
        WasmtimeRuntimeError::GuestTrap {
            phase: "filter",
            source: anyhow::Error::new(wasmtime::Trap::Interrupt),
        }
        .is_epoch_interrupt()
    );
    assert!(
        WasmtimeRuntimeError::InstantiateFailed(
            anyhow::Error::new(wasmtime::Trap::Interrupt).context("start function trapped"),
        )
        .is_epoch_interrupt()
    );
    assert!(
        WasmtimeRuntimeError::ProbeFailed {
            hook: "shape",
            reason: "failed to instantiate module: wasm trap: interrupt".to_owned(),
        }
        .is_epoch_interrupt()
    );
    assert!(
        WasmtimeRuntimeError::ProbeFailed {
            hook: "filter",
            reason: "guest trap during filter: wasm trap: interrupt".to_owned(),
        }
        .is_epoch_interrupt()
    );
    assert!(
        !WasmtimeRuntimeError::InstantiateFailed(anyhow::anyhow!("missing import"))
            .is_epoch_interrupt()
    );
}

fn append_custom_section(module: &mut Vec<u8>, name: &str, data: &[u8]) {
    fn push_leb128(buf: &mut Vec<u8>, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            buf.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    let mut payload = Vec::new();
    push_leb128(&mut payload, name.len() as u64);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    module.push(0);
    push_leb128(module, payload.len() as u64);
    module.extend_from_slice(&payload);
}

fn minimal_anthropic_filter_wasm() -> Vec<u8> {
    use cc_lb_plugin_wire::schema::{WireSchema, pack_ret};
    use cc_lb_plugin_wire::v2::FilterResponse;

    let response = rkyv::to_bytes::<rkyv::rancor::Error>(&FilterResponse {
        results: Box::new([]),
    })
    .expect("encode FilterResponse");
    let response_data: String = response.iter().map(|b| format!("\\{b:02x}")).collect();
    let packed = pack_ret(16, response.len() as u32);
    let mut wasm = wat::parse_str(format!(
        r#"(module
            (memory (export "memory") 1)
            (data (i32.const 16) "{response_data}")
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 4096)
            (func (export "cc_lb_free") (param i32 i32 i32))
            (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const {packed})
        )"#
    ))
    .expect("valid minimal filter wat");
    append_custom_section(
        &mut wasm,
        "cc_lb.schema.filter.v3",
        &<cc_lb_plugin_wire::v3::FilterRequest as WireSchema>::FINGERPRINT,
    );
    append_custom_section(
        &mut wasm,
        "cc_lb.plugin.v2",
        br#"{"name":"pooling-isolation-fixture","version":"1.0.0","description":"pooling isolation fixture","usage":"test","hooks":{"filter_anthropic":{"wire_version":3,"description":"filter","usage":"test","mode":"active"}}}"#,
    );
    wasm
}

#[test]
fn separate_pooling_runtimes_do_not_share_compiled_instance_pre() {
    use std::sync::{Arc, mpsc};

    use crate::WasmPluginWireDispatch;

    let wasm = minimal_anthropic_filter_wasm();
    let config = HotEngineConfig {
        allocation_strategy: HotEngineAllocationStrategy::Pooling,
        pool_total_memories: 1,
        pool_total_core_instances: 1,
        ..HotEngineConfig::default()
    };
    let rt_a = Arc::new(WasmtimeRuntime::new(config.clone()).expect("runtime A"));
    let rt_b = Arc::new(WasmtimeRuntime::new(config).expect("runtime B"));

    let key_a = RuntimeSlotKey::global("pooling-isolation-a", RuntimeSlotRole::Filter);
    let slot_a = rt_a
        .register_filter(key_a, "pooling-isolation-fixture", &wasm)
        .expect("runtime A registers before pool saturation");
    let dispatch_a = WasmPluginWireDispatch::from_slot(Arc::clone(&slot_a), rt_a.config_arc());

    let (entered_tx, entered_rx) = mpsc::sync_channel(0);
    let (release_tx, release_rx) = mpsc::sync_channel(0);
    let blocker = std::thread::spawn(move || {
        dispatch_a
            .call_filter_scoped(&[], |_| {
                entered_tx.send(()).expect("signal sole pooling slot held");
                let _ = release_rx.recv();
            })
            .expect("runtime A filter invocation completes");
    });
    entered_rx
        .recv()
        .expect("runtime A holds sole pooling slot");

    // While runtime A actively holds its sole pooling slot, runtime B must compile
    // and probe its own Engine-bound InstancePre without hitting PoolSaturated.
    let key_b = RuntimeSlotKey::global("pooling-isolation-b", RuntimeSlotRole::Filter);
    let register_b = rt_b.register_filter(key_b, "pooling-isolation-fixture", &wasm);
    let agnostic_b = rt_b.admit_wasm_agnostic(&wasm);
    let call_b = register_b.as_ref().ok().map(|slot_b| {
        WasmPluginWireDispatch::from_slot(Arc::clone(slot_b), rt_b.config_arc())
            .call_filter_scoped(&[], <[u8]>::to_vec)
    });

    let _ = release_tx.send(());
    blocker.join().expect("blocker thread joins");

    let slot_b = register_b.expect("runtime B registers without borrowing runtime A's pool");
    agnostic_b.expect("runtime B agnostic admission succeeds without borrowing runtime A's pool");
    let output_b = call_b
        .expect("dispatch_b built")
        .expect("runtime B executes using its own pooling slot");
    assert!(!output_b.is_empty());
    assert!(
        !Arc::ptr_eq(
            &slot_a.current.load_full().instance_pre,
            &slot_b.current.load_full().instance_pre,
        ),
        "separate WasmtimeRuntime instances must not share Engine-bound InstancePre artifacts",
    );

    // Within runtime B itself, a second slot with identical bytes still reuses runtime B's cache.
    let key_b2 = RuntimeSlotKey::new(
        "principal-b2",
        "pooling-isolation-fixture",
        RuntimeSlotRole::Filter,
    );
    let slot_b2 = rt_b
        .register_filter(key_b2, "pooling-isolation-fixture", &wasm)
        .expect("second slot on runtime B registers");
    assert!(
        Arc::ptr_eq(
            &slot_b.current.load_full().instance_pre,
            &slot_b2.current.load_full().instance_pre,
        ),
        "same WasmtimeRuntime must still reuse its own per-runtime compiled cache",
    );
    assert!(
        rt_a.compiled_cache
            .shares_global_totals_with(&rt_b.compiled_cache),
        "separate runtimes must publish cumulative entries and bytes into one shared totals ledger",
    );
}
