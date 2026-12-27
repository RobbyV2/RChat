//! Validate without instantiation. Keep the import surface and resource limits
//! aligned with apps/web/app/lib/plugins/{wasm,build/rust_worker}.ts.
use super::{Exit, Result, problem};
use std::collections::BTreeMap;
use wasmparser::{
    Encoding, FuncType, Parser, Payload, RefType, ValType,
    ValType::{I32, I64},
    Validator, WasmFeatures,
    types::EntityType,
};

pub(super) const PAGES: u64 = 1024;
pub(super) const TABLE: u64 = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dispatch {
    Message,
    Sdk,
    Event,
}

fn signature(f: &FuncType, args: &[ValType], result: &[ValType]) -> bool {
    f.params() == args && f.results() == result
}

fn import(module: &str, name: &str, f: &FuncType) -> bool {
    match (module, name) {
        ("rchat", "host_log") => signature(f, &[I32, I32], &[]),
        ("rchat", "log") => signature(f, &[I32, I32, I32], &[]),
        ("wasi_snapshot_preview1", field) => match field {
            "fd_write" => signature(f, &[I32; 4], &[I32]),
            "random_get" | "args_sizes_get" | "environ_sizes_get" | "args_get" | "environ_get" => {
                signature(f, &[I32, I32], &[I32])
            }
            "clock_time_get" => signature(f, &[I32, I64, I32], &[I32]),
            "proc_exit" => signature(f, &[I32], &[]),
            "sched_yield" => signature(f, &[], &[I32]),
            _ => false,
        },
        _ => false,
    }
}

fn inspect(bytes: &[u8]) -> Option<Dispatch> {
    // Bound section counts before allocating validation or interpreter state.
    for part in Parser::new(0).parse_all(bytes) {
        match part.ok()? {
            Payload::Version { encoding, .. } if encoding != Encoding::Module => return None,
            Payload::StartSection { .. } => return None,
            Payload::ImportSection(s) if s.count() > 128 => return None,
            Payload::ExportSection(s) if s.count() > 1024 => return None,
            Payload::MemorySection(s) if s.count() != 1 => return None,
            Payload::TableSection(s) if s.count() != 1 => return None,
            Payload::TypeSection(s) if s.count() > 65_536 => return None,
            Payload::FunctionSection(s) if s.count() > 65_536 => return None,
            Payload::GlobalSection(s) if s.count() > 65_536 => return None,
            Payload::DataSection(s) if s.count() > 65_536 => return None,
            Payload::ElementSection(s) if s.count() > 65_536 => return None,
            _ => {}
        }
    }
    let features = WasmFeatures::WASM2.difference(WasmFeatures::SIMD);
    let checked = Validator::new_with_features(features)
        .validate_all(bytes)
        .ok()?;
    let types = checked.as_ref();
    for (module, name, ty) in types.core_imports()? {
        let EntityType::Func(id) = ty else {
            return None;
        };
        if !import(module, name, types[id].unwrap_func()) {
            return None;
        }
    }
    if types.memory_count() != 1 || types.table_count() > 1 {
        return None;
    }
    let memory = types.memory_at(0);
    if memory.shared || memory.memory64 || memory.initial == 0 || memory.maximum? > PAGES {
        return None;
    }
    if types.table_count() == 1 {
        let table = types.table_at(0);
        if table.element_type != RefType::FUNCREF || table.maximum? > TABLE {
            return None;
        }
    }
    let exports: BTreeMap<_, _> = types.core_exports()?.collect();
    let has = |name: &str, args: &[ValType], results: &[ValType]| {
        let Some(EntityType::Func(id)) = exports.get(name) else {
            return false;
        };
        signature(types[*id].unwrap_func(), args, results)
    };
    if exports.contains_key("_start")
        || exports.contains_key("wasi_thread_start")
        || !matches!(exports.get("memory"), Some(EntityType::Memory(_)))
        || !has("rchat_plugin_abi", &[], &[I32])
        || !has("rchat_alloc", &[I32], &[I32])
        || (exports.contains_key("_initialize") && !has("_initialize", &[], &[]))
        || (exports.contains_key("rchat_free") && !has("rchat_free", &[I32, I32], &[]))
        || (exports.contains_key("rchat_activate")
            && !has("rchat_activate", &[], &[I32])
            && !has("rchat_activate", &[], &[]))
    {
        return None;
    }
    if exports.contains_key("rchat_on_message") {
        return has("rchat_on_message", &[I32, I32], &[I64]).then_some(Dispatch::Message);
    }
    if !exports.contains_key("rchat_activate") || !exports.contains_key("rchat_free") {
        return None;
    }
    if has("rchat_dispatch", &[I32; 3], &[]) {
        Some(Dispatch::Sdk)
    } else if has("rchat_dispatch", &[I32, I64, I32, I32], &[I32]) {
        Some(Dispatch::Event)
    } else {
        None
    }
}

pub(super) fn validate(bytes: &[u8]) -> Result<Dispatch> {
    inspect(bytes).ok_or_else(|| {
        problem(
            Exit::Refused,
            "Invalid WebAssembly or unsupported plugin imports, limits or rchat-1 exports.",
        )
    })
}
