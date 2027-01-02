//! ISO C99 Code Generator for U-Lang with typed emission and Rust-style drop/free elaboration.

use crate::ast::*;
use crate::ownership_checker::DropPlan;
use crate::type_checker::{ResolvedMethod, TryKind, TypeInfo};
use std::collections::{HashMap, HashSet};

pub struct CGenerator<'a> {
    type_info: &'a TypeInfo,
    drop_plan: &'a DropPlan,
    out: String,
    indent: usize,
    tmp_counter: usize,
    box_types: Vec<Type>,
    box_types_seen: HashSet<String>,
    vec_types: Vec<Type>,
    vec_types_seen: HashSet<String>,
    map_types: Vec<(Type, Type)>,
    map_types_seen: HashSet<String>,
    future_types: Vec<Type>,
    future_types_seen: HashSet<String>,
    fn_types: Vec<(Vec<Type>, Type)>,
    fn_types_seen: HashSet<String>,
    tuple_types: Vec<Vec<Type>>,
    tuple_types_seen: HashSet<String>,
    uses_async: bool,
    uses_actors: bool,
    uses_sys_time: bool,
    uses_net: bool,
    uses_fs_os: bool,
    uses_crypto_rand: bool,
    uses_sync: bool,
    uses_gui: bool,
    uses_gui_state: bool,
    pre_stmts: Vec<String>,
    current_actor_name: Option<String>,
    current_actor_state: HashSet<String>,
    current_in_sm: bool,
    current_sm_frame_vars: HashSet<String>,
    current_sm_await_results: HashMap<NodeId, String>,
    current_decl_scopes: Vec<HashMap<String, NodeId>>,
    current_fn_return: Type,
    current_is_main: bool,
    uses_exports: bool,
    exported_fn_names: HashMap<String, String>,
    source_file: Option<String>,
    last_emitted_line: usize,
}

impl<'a> CGenerator<'a> {
    pub fn new(type_info: &'a TypeInfo, drop_plan: &'a DropPlan) -> Self {
        Self {
            type_info,
            drop_plan,
            out: String::new(),
            indent: 0,
            tmp_counter: 0,
            box_types: Vec::new(),
            box_types_seen: HashSet::new(),
            vec_types: Vec::new(),
            vec_types_seen: HashSet::new(),
            map_types: Vec::new(),
            map_types_seen: HashSet::new(),
            future_types: Vec::new(),
            future_types_seen: HashSet::new(),
            fn_types: Vec::new(),
            fn_types_seen: HashSet::new(),
            tuple_types: Vec::new(),
            tuple_types_seen: HashSet::new(),
            uses_async: false,
            uses_actors: false,
            uses_sys_time: false,
            uses_net: false,
            uses_fs_os: false,
            uses_crypto_rand: false,
            uses_sync: false,
            uses_gui: false,
            uses_gui_state: false,
            pre_stmts: Vec::new(),
            current_actor_name: None,
            current_actor_state: HashSet::new(),
            current_in_sm: false,
            current_sm_frame_vars: HashSet::new(),
            current_sm_await_results: HashMap::new(),
            current_decl_scopes: Vec::new(),
            current_fn_return: Type::Void,
            current_is_main: false,
            uses_exports: false,
            exported_fn_names: HashMap::new(),
            source_file: None,
            last_emitted_line: 0,
        }
    }

    /// Opt-in source file path for emitting C99 `#line` debug mapping directives.
    pub fn with_source_file(mut self, path: impl Into<String>) -> Self {
        self.source_file = Some(path.into());
        self
    }

    pub fn generate(mut self, program: &Program) -> String {
        self.collect_generic_types();
        self.uses_async = !self.future_types.is_empty()
            || program
                .declarations
                .iter()
                .any(|d| matches!(d, Declaration::Function(f) if f.is_async));
        self.uses_actors = program
            .declarations
            .iter()
            .any(|d| matches!(d, Declaration::Actor(_)));
        self.uses_sys_time = program_uses_time(program);
        self.uses_net = program_uses_net(program);
        self.uses_fs_os = program_uses_fs_os(program);
        self.uses_crypto_rand = program_uses_crypto_rand(program);
        self.uses_sync = program_uses_sync(program);
        self.uses_gui = program
            .declarations
            .iter()
            .any(|d| matches!(d, Declaration::UiBlock(_)));
        self.uses_gui_state = program_uses_gui_state(program);
        self.uses_exports = program
            .declarations
            .iter()
            .any(|d| matches!(d, Declaration::Function(f) if f.is_export && f.name != "main"));
        for decl in &program.declarations {
            if let Declaration::Function(f) = decl {
                if (f.is_export || f.is_no_mangle) && f.name != "main" {
                    self.exported_fn_names
                        .insert(f.name.clone(), c_fn_symbol_name(f));
                }
            }
        }
        self.emit_preamble();
        self.emit_extern_decls(program);
        self.emit_const_decls(program);
        self.emit_struct_forward_decls(program);
        self.emit_collection_typedefs();
        self.emit_struct_bodies(program);
        self.emit_struct_helper_protos(program);
        self.emit_dyn_trait_defs(program);
        self.emit_box_helpers();
        self.emit_vec_helpers();
        self.emit_hashmap_helpers();
        self.emit_struct_helpers(program);
        self.emit_future_helpers();
        self.emit_actor_defs(program);
        self.emit_prototypes(program);
        self.emit_dyn_trait_vtables(program);
        self.emit_closure_trampolines_and_defs(program);
        self.emit_implementations(program);
        if let Some(gui_code) = crate::codegen::gui::emit_ui_blocks(program) {
            self.out.push('\n');
            self.out.push_str(&gui_code);
            let has_main = program
                .declarations
                .iter()
                .any(|d| matches!(d, Declaration::Function(f) if f.name == "main"));
            if !has_main {
                if let Some(first_ui) = program.declarations.iter().find_map(|d| match d {
                    Declaration::UiBlock(u) => Some(u.name.as_str()),
                    _ => None,
                }) {
                    self.emit_line(&format!(
                        "\nint main(int argc, char** argv) {{\n    u__argc = argc; u__argv = argv;\n    return u_launch_ui_{}();\n}}",
                        first_ui
                    ));
                }
            }
        }
        self.out
    }

    fn next_tmp(&mut self, prefix: &str) -> String {
        self.tmp_counter += 1;
        format!("__u_{}_{}", prefix, self.tmp_counter)
    }

    fn collect_generic_types(&mut self) {
        let mut all_types: Vec<Type> = Vec::new();
        all_types.extend(self.type_info.expr_types.values().cloned());
        all_types.extend(self.type_info.var_types.values().cloned());
        for s in self.type_info.structs.values() {
            for (_, ty) in &s.fields {
                all_types.push(ty.clone());
            }
        }
        for e in self.type_info.enums.values() {
            for v in &e.variants {
                if let Some(pty) = &v.payload {
                    all_types.push(pty.clone());
                }
            }
        }
        for f in self.type_info.functions.values() {
            all_types.extend(f.params.iter().cloned());
            all_types.push(f.return_type.clone());
        }
        for m in self.type_info.methods.values() {
            for p in &m.params {
                all_types.push(p.ty.clone());
            }
            all_types.push(m.return_type.clone());
        }
        for cl in self.type_info.closure_info.values() {
            for p in &cl.params {
                all_types.push(p.ty.clone());
            }
            all_types.push(cl.return_type.clone());
            for (_, cty) in &cl.captures {
                all_types.push(cty.clone());
            }
        }
        for res in self.type_info.method_resolutions.values() {
            if let ResolvedMethod::HashMapMethod {
                key_type,
                val_type,
                method_name,
                ..
            } = res
            {
                if method_name == "keys" {
                    all_types.push(Type::Vec(Box::new(key_type.clone())));
                } else if method_name == "entries" {
                    all_types.push(Type::Vec(Box::new(Type::Tuple(vec![
                        key_type.clone(),
                        val_type.clone(),
                    ]))));
                }
            }
        }
        for ty in all_types {
            self.register_generic_recursive(&ty);
        }
    }

    fn register_generic_recursive(&mut self, ty: &Type) {
        match ty {
            Type::Box(inner) => {
                self.register_generic_recursive(inner);
                let key = mangle_type(inner);
                if self.box_types_seen.insert(key) {
                    self.box_types.push((**inner).clone());
                }
            }
            Type::Vec(inner) => {
                self.register_generic_recursive(inner);
                let key = mangle_type(inner);
                if self.vec_types_seen.insert(key) {
                    self.vec_types.push((**inner).clone());
                }
            }
            Type::HashMap(k, v) => {
                self.register_generic_recursive(k);
                self.register_generic_recursive(v);
                let key = format!("{}_{}", mangle_type(k), mangle_type(v));
                if self.map_types_seen.insert(key) {
                    self.map_types.push(((**k).clone(), (**v).clone()));
                }
            }
            Type::Future(inner) => {
                self.register_generic_recursive(inner);
                let key = mangle_type(inner);
                if self.future_types_seen.insert(key) {
                    self.future_types.push((**inner).clone());
                }
            }
            Type::Ref { inner, .. } => self.register_generic_recursive(inner),
            Type::Function { params, ret } => {
                for p in params {
                    self.register_generic_recursive(p);
                }
                self.register_generic_recursive(ret);
                let key = mangle_type(ty);
                if self.fn_types_seen.insert(key) {
                    self.fn_types.push((params.clone(), (**ret).clone()));
                }
            }
            Type::Tuple(elems) => {
                for elem in elems {
                    self.register_generic_recursive(elem);
                }
                let key = mangle_type(ty);
                if self.tuple_types_seen.insert(key) {
                    self.tuple_types.push(elems.clone());
                }
            }
            _ => {}
        }
    }

    // ==================== Preamble & Inline Runtime ====================

    fn emit_preamble(&mut self) {
        self.out.push_str(
            r#"/* Generated by U-Lang Compiler (ISO C99) */
#if defined(_WIN32) && !defined(_WIN32_WINNT)
#define _WIN32_WINNT 0x0600
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#if defined(__GNUC__) || defined(__clang__)
#define U_MAYBE_UNUSED __attribute__((unused))
#else
#define U_MAYBE_UNUSED
#endif
#if defined(_MSC_VER)
#define U_THREAD_LOCAL __declspec(thread)
#elif defined(__GNUC__) || defined(__clang__)
#define U_THREAD_LOCAL __thread
#else
#define U_THREAD_LOCAL
#endif
"#,
        );
        if self.uses_exports {
            self.out.push_str(
                r#"#if defined(_WIN32)
#define U_EXPORT __declspec(dllexport)
#elif defined(__GNUC__) || defined(__clang__)
#define U_EXPORT __attribute__((visibility("default")))
#else
#define U_EXPORT
#endif
"#,
            );
        }
        self.out.push_str(
            r#"#ifndef U_CLOSURE_ENV_BYTES
#define U_CLOSURE_ENV_BYTES 64u
#endif
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>

/* Well-defined two's-complement wrapping arithmetic and masked shifts for signed
 * integers in ISO C99 (avoids signed overflow and shift-count UB without -fwrapv). */
static inline U_MAYBE_UNUSED int8_t u_wrap_add_i8(int8_t a, int8_t b) { return (int8_t)((uint32_t)(uint8_t)a + (uint32_t)(uint8_t)b); }
static inline U_MAYBE_UNUSED int8_t u_wrap_sub_i8(int8_t a, int8_t b) { return (int8_t)((uint32_t)(uint8_t)a - (uint32_t)(uint8_t)b); }
static inline U_MAYBE_UNUSED int8_t u_wrap_mul_i8(int8_t a, int8_t b) { return (int8_t)((uint32_t)(uint8_t)a * (uint32_t)(uint8_t)b); }
static inline U_MAYBE_UNUSED int8_t u_wrap_neg_i8(int8_t a) { return (int8_t)(0u - (uint32_t)(uint8_t)a); }
static inline U_MAYBE_UNUSED int16_t u_wrap_add_i16(int16_t a, int16_t b) { return (int16_t)((uint32_t)(uint16_t)a + (uint32_t)(uint16_t)b); }
static inline U_MAYBE_UNUSED int16_t u_wrap_sub_i16(int16_t a, int16_t b) { return (int16_t)((uint32_t)(uint16_t)a - (uint32_t)(uint16_t)b); }
static inline U_MAYBE_UNUSED int16_t u_wrap_mul_i16(int16_t a, int16_t b) { return (int16_t)((uint32_t)(uint16_t)a * (uint32_t)(uint16_t)b); }
static inline U_MAYBE_UNUSED int16_t u_wrap_neg_i16(int16_t a) { return (int16_t)(0u - (uint32_t)(uint16_t)a); }
static inline U_MAYBE_UNUSED int32_t u_wrap_add_i32(int32_t a, int32_t b) { return (int32_t)((uint32_t)a + (uint32_t)b); }
static inline U_MAYBE_UNUSED int32_t u_wrap_sub_i32(int32_t a, int32_t b) { return (int32_t)((uint32_t)a - (uint32_t)b); }
static inline U_MAYBE_UNUSED int32_t u_wrap_mul_i32(int32_t a, int32_t b) { return (int32_t)((uint32_t)a * (uint32_t)b); }
static inline U_MAYBE_UNUSED int32_t u_wrap_neg_i32(int32_t a) { return (int32_t)(0u - (uint32_t)a); }
static inline U_MAYBE_UNUSED int64_t u_wrap_add_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a + (uint64_t)b); }
static inline U_MAYBE_UNUSED int64_t u_wrap_sub_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a - (uint64_t)b); }
static inline U_MAYBE_UNUSED int64_t u_wrap_mul_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a * (uint64_t)b); }
static inline U_MAYBE_UNUSED int64_t u_wrap_neg_i64(int64_t a) { return (int64_t)(0ULL - (uint64_t)a); }
static inline U_MAYBE_UNUSED int8_t u_shl_i8(int8_t a, uint32_t b) { return (int8_t)((uint32_t)(uint8_t)a << (b & 7u)); }
static inline U_MAYBE_UNUSED int16_t u_shl_i16(int16_t a, uint32_t b) { return (int16_t)((uint32_t)(uint16_t)a << (b & 15u)); }
static inline U_MAYBE_UNUSED int32_t u_shl_i32(int32_t a, uint32_t b) { return (int32_t)((uint32_t)a << (b & 31u)); }
static inline U_MAYBE_UNUSED int64_t u_shl_i64(int64_t a, uint32_t b) { return (int64_t)((uint64_t)a << (b & 63u)); }
static inline U_MAYBE_UNUSED int8_t u_shr_i8(int8_t a, uint32_t b) { return (int8_t)(a >> (b & 7u)); }
static inline U_MAYBE_UNUSED int16_t u_shr_i16(int16_t a, uint32_t b) { return (int16_t)(a >> (b & 15u)); }
static inline U_MAYBE_UNUSED int32_t u_shr_i32(int32_t a, uint32_t b) { return a >> (b & 31u); }
static inline U_MAYBE_UNUSED int64_t u_shr_i64(int64_t a, uint32_t b) { return a >> (b & 63u); }

#ifdef U_CHECK_LEAKS
typedef struct {
    size_t size;
    size_t magic;
} u_alloc_hdr_t;
#define U_ALLOC_HDR_SIZE ((sizeof(u_alloc_hdr_t) + 15u) & ~(size_t)15u)
#define U_ALLOC_HDR_MAGIC ((size_t)0x554C4D45UL)
#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__STDC_NO_ATOMICS__)
#include <stdatomic.h>
static _Atomic int64_t u__live_allocs = 0;
static _Atomic int64_t u__total_allocs = 0;
static _Atomic int64_t u__total_frees = 0;
static _Atomic int64_t u__peak_live_allocs = 0;
static _Atomic int64_t u__live_bytes = 0;
static _Atomic int64_t u__peak_live_bytes = 0;
static inline U_MAYBE_UNUSED int64_t u__stat_load(_Atomic int64_t* p) {
    return atomic_load_explicit(p, memory_order_relaxed);
}
static inline U_MAYBE_UNUSED void u__stat_update_peak(_Atomic int64_t* peak_ptr, int64_t val) {
    int64_t peak = atomic_load_explicit(peak_ptr, memory_order_relaxed);
    while (val > peak &&
           !atomic_compare_exchange_weak_explicit(
               peak_ptr, &peak, val, memory_order_relaxed, memory_order_relaxed)) {
    }
}
static inline U_MAYBE_UNUSED void u__record_alloc(size_t sz) {
    int64_t live = atomic_fetch_add_explicit(&u__live_allocs, 1, memory_order_relaxed) + 1;
    (void)atomic_fetch_add_explicit(&u__total_allocs, 1, memory_order_relaxed);
    int64_t bytes = atomic_fetch_add_explicit(&u__live_bytes, (int64_t)sz, memory_order_relaxed) + (int64_t)sz;
    u__stat_update_peak(&u__peak_live_allocs, live);
    u__stat_update_peak(&u__peak_live_bytes, bytes);
}
static inline U_MAYBE_UNUSED void u__record_free(size_t sz) {
    (void)atomic_fetch_sub_explicit(&u__live_allocs, 1, memory_order_relaxed);
    (void)atomic_fetch_add_explicit(&u__total_frees, 1, memory_order_relaxed);
    (void)atomic_fetch_sub_explicit(&u__live_bytes, (int64_t)sz, memory_order_relaxed);
}
#elif defined(_MSC_VER)
#include <intrin.h>
static volatile int64_t u__live_allocs = 0;
static volatile int64_t u__total_allocs = 0;
static volatile int64_t u__total_frees = 0;
static volatile int64_t u__peak_live_allocs = 0;
static volatile int64_t u__live_bytes = 0;
static volatile int64_t u__peak_live_bytes = 0;
static inline U_MAYBE_UNUSED int64_t u__stat_load(volatile int64_t* p) {
    return _InterlockedCompareExchange64((volatile __int64*)p, 0, 0);
}
static inline U_MAYBE_UNUSED int64_t u__stat_add(volatile int64_t* p, int64_t delta) {
#if defined(_M_X64) || defined(_M_ARM64)
    return _InterlockedExchangeAdd64((volatile __int64*)p, delta) + delta;
#else
    int64_t cur = u__stat_load(p);
    for (;;) {
        int64_t next = cur + delta;
        int64_t prev = _InterlockedCompareExchange64((volatile __int64*)p, next, cur);
        if (prev == cur) return next;
        cur = prev;
    }
#endif
}
static inline U_MAYBE_UNUSED void u__stat_update_peak(volatile int64_t* peak_ptr, int64_t val) {
    int64_t peak = u__stat_load(peak_ptr);
    while (val > peak) {
        int64_t prev = _InterlockedCompareExchange64((volatile __int64*)peak_ptr, val, peak);
        if (prev == peak) break;
        peak = prev;
    }
}
static inline U_MAYBE_UNUSED void u__record_alloc(size_t sz) {
    int64_t live = _InterlockedIncrement64((volatile __int64*)&u__live_allocs);
    (void)_InterlockedIncrement64((volatile __int64*)&u__total_allocs);
    int64_t bytes = u__stat_add(&u__live_bytes, (int64_t)sz);
    u__stat_update_peak(&u__peak_live_allocs, live);
    u__stat_update_peak(&u__peak_live_bytes, bytes);
}
static inline U_MAYBE_UNUSED void u__record_free(size_t sz) {
    (void)_InterlockedDecrement64((volatile __int64*)&u__live_allocs);
    (void)_InterlockedIncrement64((volatile __int64*)&u__total_frees);
    (void)u__stat_add(&u__live_bytes, -(int64_t)sz);
}
#elif defined(__GNUC__) || defined(__clang__)
static volatile int64_t u__live_allocs = 0;
static volatile int64_t u__total_allocs = 0;
static volatile int64_t u__total_frees = 0;
static volatile int64_t u__peak_live_allocs = 0;
static volatile int64_t u__live_bytes = 0;
static volatile int64_t u__peak_live_bytes = 0;
#ifdef __ATOMIC_RELAXED
static inline U_MAYBE_UNUSED int64_t u__stat_load(volatile int64_t* p) {
    return __atomic_load_n(p, __ATOMIC_RELAXED);
}
static inline U_MAYBE_UNUSED void u__stat_update_peak(volatile int64_t* peak_ptr, int64_t val) {
    int64_t peak = __atomic_load_n(peak_ptr, __ATOMIC_RELAXED);
    while (val > peak &&
           !__atomic_compare_exchange_n(peak_ptr, &peak, val, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
    }
}
static inline U_MAYBE_UNUSED void u__record_alloc(size_t sz) {
    int64_t live = __atomic_add_fetch(&u__live_allocs, 1, __ATOMIC_RELAXED);
    (void)__atomic_fetch_add(&u__total_allocs, 1, __ATOMIC_RELAXED);
    int64_t bytes = __atomic_add_fetch(&u__live_bytes, (int64_t)sz, __ATOMIC_RELAXED);
    u__stat_update_peak(&u__peak_live_allocs, live);
    u__stat_update_peak(&u__peak_live_bytes, bytes);
}
static inline U_MAYBE_UNUSED void u__record_free(size_t sz) {
    (void)__atomic_fetch_sub(&u__live_allocs, 1, __ATOMIC_RELAXED);
    (void)__atomic_fetch_add(&u__total_frees, 1, __ATOMIC_RELAXED);
    (void)__atomic_fetch_sub(&u__live_bytes, (int64_t)sz, __ATOMIC_RELAXED);
}
#else
static inline U_MAYBE_UNUSED int64_t u__stat_load(volatile int64_t* p) {
    return __sync_fetch_and_add((volatile int64_t*)p, 0);
}
static inline U_MAYBE_UNUSED void u__stat_update_peak(volatile int64_t* peak_ptr, int64_t val) {
    int64_t peak = u__stat_load(peak_ptr);
    while (val > peak && !__sync_bool_compare_and_swap(peak_ptr, peak, val)) {
        peak = u__stat_load(peak_ptr);
    }
}
static inline U_MAYBE_UNUSED void u__record_alloc(size_t sz) {
    int64_t live = __sync_add_and_fetch(&u__live_allocs, 1);
    (void)__sync_fetch_and_add(&u__total_allocs, 1);
    int64_t bytes = __sync_add_and_fetch(&u__live_bytes, (int64_t)sz);
    u__stat_update_peak(&u__peak_live_allocs, live);
    u__stat_update_peak(&u__peak_live_bytes, bytes);
}
static inline U_MAYBE_UNUSED void u__record_free(size_t sz) {
    (void)__sync_fetch_and_sub(&u__live_allocs, 1);
    (void)__sync_fetch_and_add(&u__total_frees, 1);
    (void)__sync_fetch_and_sub(&u__live_bytes, (int64_t)sz);
}
#endif
#else
static int64_t u__live_allocs = 0;
static int64_t u__total_allocs = 0;
static int64_t u__total_frees = 0;
static int64_t u__peak_live_allocs = 0;
static int64_t u__live_bytes = 0;
static int64_t u__peak_live_bytes = 0;
static inline U_MAYBE_UNUSED int64_t u__stat_load(const int64_t* p) {
    return *p;
}
static inline U_MAYBE_UNUSED void u__record_alloc(size_t sz) {
    u__live_allocs++;
    u__total_allocs++;
    u__live_bytes += (int64_t)sz;
    if (u__live_allocs > u__peak_live_allocs) u__peak_live_allocs = u__live_allocs;
    if (u__live_bytes > u__peak_live_bytes) u__peak_live_bytes = u__live_bytes;
}
static inline U_MAYBE_UNUSED void u__record_free(size_t sz) {
    u__live_allocs--;
    u__total_frees++;
    u__live_bytes -= (int64_t)sz;
}
#endif
static inline U_MAYBE_UNUSED void* u_alloc(size_t sz) {
    size_t req = sz ? sz : 1;
    if (req > (size_t)-1 - U_ALLOC_HDR_SIZE) {
        fprintf(stderr, "u runtime: allocation size overflow\n");
        abort();
    }
    unsigned char* raw = (unsigned char*)malloc(U_ALLOC_HDR_SIZE + req);
    if (!raw) { fprintf(stderr, "u runtime: out of memory\n"); abort(); }
    u_alloc_hdr_t* hdr = (u_alloc_hdr_t*)raw;
    hdr->size = req;
    hdr->magic = U_ALLOC_HDR_MAGIC;
    u__record_alloc(req);
    return (void*)(raw + U_ALLOC_HDR_SIZE);
}
static inline U_MAYBE_UNUSED void u_dealloc(void* p) {
    if (!p) return;
    unsigned char* raw = ((unsigned char*)p) - U_ALLOC_HDR_SIZE;
    u_alloc_hdr_t* hdr = (u_alloc_hdr_t*)raw;
    if (hdr->magic != U_ALLOC_HDR_MAGIC) {
        fprintf(
            stderr,
            "[U_CHECK_LEAKS] U_LEAK_DETECTED: %s in u_dealloc (ptr=%p, magic=0x%llx)\n",
            hdr->magic == 0u ? "double free" : "invalid free or corrupted header",
            p,
            (unsigned long long)hdr->magic
        );
        _Exit(99);
    }
    size_t sz = hdr->size;
    hdr->magic = 0;
    u__record_free(sz);
    free(raw);
}
static inline U_MAYBE_UNUSED void* u_realloc(void* p, size_t sz) {
    if (!p) return u_alloc(sz);
    unsigned char* raw = ((unsigned char*)p) - U_ALLOC_HDR_SIZE;
    u_alloc_hdr_t* hdr = (u_alloc_hdr_t*)raw;
    if (hdr->magic != U_ALLOC_HDR_MAGIC) {
        fprintf(
            stderr,
            "[U_CHECK_LEAKS] U_LEAK_DETECTED: %s in u_realloc (ptr=%p, magic=0x%llx)\n",
            hdr->magic == 0u ? "double free" : "invalid free or corrupted header",
            p,
            (unsigned long long)hdr->magic
        );
        _Exit(99);
    }
    size_t old_sz = hdr->size;
    size_t req = sz ? sz : 1;
    void* np = u_alloc(req);
    size_t copy_sz = old_sz < req ? old_sz : req;
    if (copy_sz > 0) memcpy(np, p, copy_sz);
    u_dealloc(p);
    return np;
}
static void U_MAYBE_UNUSED u__check_leaks_atexit(void) {
    int64_t live_allocs = u__stat_load(&u__live_allocs);
    int64_t live_bytes = u__stat_load(&u__live_bytes);
    int64_t total_allocs = u__stat_load(&u__total_allocs);
    int64_t total_frees = u__stat_load(&u__total_frees);
    int64_t peak_allocs = u__stat_load(&u__peak_live_allocs);
    int64_t peak_bytes = u__stat_load(&u__peak_live_bytes);
    if (live_allocs != 0 || live_bytes != 0 || total_allocs != total_frees) {
        fprintf(
            stderr,
            "[U_CHECK_LEAKS] U_LEAK_DETECTED: %lld live allocation(s), %lld live byte(s) not freed (total allocs=%lld, frees=%lld, peak_allocs=%lld, peak_bytes=%lld)\n",
            (long long)live_allocs,
            (long long)live_bytes,
            (long long)total_allocs,
            (long long)total_frees,
            (long long)peak_allocs,
            (long long)peak_bytes
        );
        _Exit(99);
    }
}
#else
static inline U_MAYBE_UNUSED void* u_alloc(size_t sz) {
    void* p = malloc(sz ? sz : 1);
    if (!p) { fprintf(stderr, "u runtime: out of memory\n"); abort(); }
    return p;
}
static inline U_MAYBE_UNUSED void u_dealloc(void* p) {
    free(p);
}
static inline U_MAYBE_UNUSED void* u_realloc(void* p, size_t sz) {
    void* np = realloc(p, sz ? sz : 1);
    if (!np) { fprintf(stderr, "u runtime: out of memory\n"); abort(); }
    return np;
}
#endif

#if defined(__GNUC__) || defined(__clang__)
static U_MAYBE_UNUSED __attribute__((noinline, noreturn)) void u__vec_oob_panic(int64_t idx, size_t len) {
#else
static U_MAYBE_UNUSED void u__vec_oob_panic(int64_t idx, size_t len) {
#endif
    fprintf(stderr, "u runtime panic: Vec index %lld out of bounds (len %zu)\n", (long long)idx, len);
    abort();
}

typedef struct {
    char* data;
    size_t len;
} u_string_t;

static inline U_MAYBE_UNUSED u_string_t u_string_from(const char* s) {
    size_t len = s ? strlen(s) : 0;
    char* buf = (char*)u_alloc(len + 1);
    if (len > 0) memcpy(buf, s, len);
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_string_clone(const u_string_t* s) {
    size_t len = (s && s->data) ? s->len : 0;
    char* buf = (char*)u_alloc(len + 1);
    if (len > 0) memcpy(buf, s->data, len);
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_string_concat(const u_string_t* a, const u_string_t* b) {
    size_t la = (a && a->data) ? a->len : 0;
    size_t lb = (b && b->data) ? b->len : 0;
    char* buf = (char*)u_alloc(la + lb + 1);
    if (la > 0) memcpy(buf, a->data, la);
    if (lb > 0) memcpy(buf + la, b->data, lb);
    buf[la + lb] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = la + lb;
    return out;
}

static inline U_MAYBE_UNUSED int64_t u_string_len(const u_string_t* s) {
    return (s && s->data) ? (int64_t)s->len : 0;
}

static inline U_MAYBE_UNUSED int32_t u_str_byte_at(const u_string_t* s, int64_t idx) {
    if (!s || !s->data || idx < 0 || (size_t)idx >= s->len) return -1;
    return (int32_t)(uint8_t)s->data[idx];
}

static inline U_MAYBE_UNUSED int64_t u_str_utf8_len(const u_string_t* s) {
    if (!s || !s->data || s->len == 0) return 0;
    int64_t count = 0;
    for (size_t i = 0; i < s->len; i++) {
        if (((uint8_t)s->data[i] & 0xC0u) != 0x80u) count++;
    }
    return count;
}

static inline U_MAYBE_UNUSED bool u_string_eq(const u_string_t* a, const u_string_t* b) {
    if (!a || !b) return a == b;
    if (a->len != b->len) return false;
    if (a->len == 0) return true;
    return memcmp(a->data, b->data, a->len) == 0;
}

static inline U_MAYBE_UNUSED void u_string_drop(u_string_t* s) {
    if (s && s->data) {
        u_dealloc(s->data);
        s->data = NULL;
        s->len = 0;
    }
}

static inline U_MAYBE_UNUSED void u_string_append_str(u_string_t* acc, const u_string_t* piece) {
    if (!acc || !piece || !piece->data || piece->len == 0) return;
    u_string_t next = u_string_concat(acc, piece);
    u_string_drop(acc);
    *acc = next;
}

static inline U_MAYBE_UNUSED void u_string_append_cstr(u_string_t* acc, const char* s) {
    if (!acc || !s) return;
    size_t slen = strlen(s);
    if (slen == 0) return;
    size_t alen = acc->data ? acc->len : 0;
    char* buf = (char*)u_alloc(alen + slen + 1);
    if (alen > 0) memcpy(buf, acc->data, alen);
    memcpy(buf + alen, s, slen);
    buf[alen + slen] = '\0';
    u_string_drop(acc);
    acc->data = buf;
    acc->len = alen + slen;
}

static inline U_MAYBE_UNUSED uint64_t u_hash_string(const u_string_t* s) {
    uint64_t h = 14695981039346656037ULL;
    if (s && s->data) {
        for (size_t i = 0; i < s->len; i++) {
            h ^= (uint8_t)s->data[i];
            h *= 1099511628211ULL;
        }
    }
    return h;
}
static inline U_MAYBE_UNUSED uint64_t u_hash_u64_mix(uint64_t x) {
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}
static inline U_MAYBE_UNUSED uint64_t u_hash_i8(const int8_t* v) { return u_hash_u64_mix((uint64_t)(uint8_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_i16(const int16_t* v) { return u_hash_u64_mix((uint64_t)(uint16_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_i32(const int32_t* v) {
    return u_hash_u64_mix((uint64_t)(uint32_t)(*v));
}
static inline U_MAYBE_UNUSED uint64_t u_hash_i64(const int64_t* v) {
    return u_hash_u64_mix((uint64_t)(*v));
}
static inline U_MAYBE_UNUSED uint64_t u_hash_u8(const uint8_t* v) { return u_hash_u64_mix((uint64_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_u16(const uint16_t* v) { return u_hash_u64_mix((uint64_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_u32(const uint32_t* v) { return u_hash_u64_mix((uint64_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_u64(const uint64_t* v) { return u_hash_u64_mix(*v); }
static inline U_MAYBE_UNUSED uint64_t u_hash_char(const uint32_t* v) { return u_hash_u64_mix((uint64_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_usize(const size_t* v) { return u_hash_u64_mix((uint64_t)(*v)); }
static inline U_MAYBE_UNUSED uint64_t u_hash_f32(const float* v) {
    float norm = (*v == 0.0f) ? 0.0f : *v;
    uint32_t bits = 0;
    memcpy(&bits, &norm, sizeof(bits));
    return u_hash_u64_mix((uint64_t)bits);
}
static inline U_MAYBE_UNUSED uint64_t u_hash_f64(const double* v) {
    double norm = (*v == 0.0) ? 0.0 : *v;
    uint64_t bits = 0;
    memcpy(&bits, &norm, sizeof(bits));
    return u_hash_u64_mix(bits);
}
static inline U_MAYBE_UNUSED uint64_t u_hash_bool(const bool* v) {
    return u_hash_u64_mix((uint64_t)(*v ? 1u : 0u));
}
static inline U_MAYBE_UNUSED uint64_t u_hash_str(const char* const* s) {
    uint64_t h = 14695981039346656037ULL;
    if (s && *s) {
        for (const unsigned char* p = (const unsigned char*)(*s); *p; p++) {
            h ^= (uint64_t)(*p);
            h *= 1099511628211ULL;
        }
    }
    return h;
}
static inline U_MAYBE_UNUSED uint64_t u_hash_ptr(void* const* p) {
    return u_hash_u64_mix((uint64_t)(uintptr_t)(p ? *p : NULL));
}
static inline U_MAYBE_UNUSED bool u_eq_i8(const int8_t* a, const int8_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_i16(const int16_t* a, const int16_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_i32(const int32_t* a, const int32_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_i64(const int64_t* a, const int64_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_u8(const uint8_t* a, const uint8_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_u16(const uint16_t* a, const uint16_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_u32(const uint32_t* a, const uint32_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_u64(const uint64_t* a, const uint64_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_char(const uint32_t* a, const uint32_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_usize(const size_t* a, const size_t* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_f32(const float* a, const float* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_f64(const double* a, const double* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_bool(const bool* a, const bool* b) { return *a == *b; }
static inline U_MAYBE_UNUSED bool u_eq_str(const char* const* a, const char* const* b) {
    const char* sa = (a && *a) ? *a : "";
    const char* sb = (b && *b) ? *b : "";
    return strcmp(sa, sb) == 0;
}
static inline U_MAYBE_UNUSED bool u_eq_ptr(void* const* a, void* const* b) {
    return (a ? *a : NULL) == (b ? *b : NULL);
}

static inline U_MAYBE_UNUSED void u_print_i32(int32_t v) { printf("%d\n", v); }
static inline U_MAYBE_UNUSED void u_print_i64(int64_t v) { printf("%lld\n", (long long)v); }
static inline U_MAYBE_UNUSED void u_print_u64(uint64_t v) { printf("%llu\n", (unsigned long long)v); }
static inline U_MAYBE_UNUSED size_t u_encode_utf8(uint32_t c, char* out) {
    if (c <= 0x7Fu) {
        out[0] = (char)c;
        return 1u;
    } else if (c <= 0x7FFu) {
        out[0] = (char)(0xC0u | (c >> 6));
        out[1] = (char)(0x80u | (c & 0x3Fu));
        return 2u;
    } else if (c <= 0xFFFFu && !(c >= 0xD800u && c <= 0xDFFFu)) {
        out[0] = (char)(0xE0u | (c >> 12));
        out[1] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        out[2] = (char)(0x80u | (c & 0x3Fu));
        return 3u;
    } else if (c <= 0x10FFFFu) {
        out[0] = (char)(0xF0u | (c >> 18));
        out[1] = (char)(0x80u | ((c >> 12) & 0x3Fu));
        out[2] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        out[3] = (char)(0x80u | (c & 0x3Fu));
        return 4u;
    }
    out[0] = (char)0xEFu;
    out[1] = (char)0xBFu;
    out[2] = (char)0xBDu;
    return 3u;
}
static inline U_MAYBE_UNUSED void u_print_char(uint32_t c) {
    char buf[4];
    size_t n = u_encode_utf8(c, buf);
    fwrite(buf, 1u, n, stdout);
    fputc('\n', stdout);
}
static inline U_MAYBE_UNUSED void u_print_f64(double v) { printf("%g\n", v); }
static inline U_MAYBE_UNUSED void u_print_bool(bool v) { printf("%s\n", v ? "true" : "false"); }
static inline U_MAYBE_UNUSED void u_print_str(const char* s) { printf("%s\n", s ? s : "(null)"); }
static inline U_MAYBE_UNUSED void u_print_string(const u_string_t* s) { printf("%s\n", (s && s->data) ? s->data : ""); }
static inline U_MAYBE_UNUSED void u_print_ptr(const void* p) { printf("%p\n", p); }

static inline U_MAYBE_UNUSED u_string_t u_string_from_len(const char* s, size_t len) {
    char* buf = (char*)u_alloc(len + 1u);
    if (len > 0 && s) memcpy(buf, s, len);
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_int_to_string(int64_t n) {
    char buf[32];
    int len = snprintf(buf, sizeof(buf), "%lld", (long long)n);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(buf)) len = (int)(sizeof(buf) - 1u);
    return u_string_from_len(buf, (size_t)len);
}

static inline U_MAYBE_UNUSED u_string_t u_uint_to_string(uint64_t n) {
    char buf[32];
    int len = snprintf(buf, sizeof(buf), "%llu", (unsigned long long)n);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(buf)) len = (int)(sizeof(buf) - 1u);
    return u_string_from_len(buf, (size_t)len);
}

static inline U_MAYBE_UNUSED u_string_t u_str_from_u64(uint64_t n) {
    return u_uint_to_string(n);
}

static inline U_MAYBE_UNUSED u_string_t u_str_from_char(uint32_t c) {
    char tmp[4];
    size_t n = u_encode_utf8(c, tmp);
    char* buf = (char*)u_alloc(n + 1u);
    memcpy(buf, tmp, n);
    buf[n] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = n;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_float_to_string(double v) {
    char buf[64];
    int len = snprintf(buf, sizeof(buf), "%g", v);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(buf)) len = (int)(sizeof(buf) - 1u);
    return u_string_from_len(buf, (size_t)len);
}

typedef struct {
    char sbuf[128];
    char* data;
    size_t len;
    size_t cap;
} u_strbuf_t;

static inline U_MAYBE_UNUSED void u_strbuf_init(u_strbuf_t* b) {
    b->data = b->sbuf;
    b->len = 0;
    b->cap = sizeof(b->sbuf);
    b->sbuf[0] = '\0';
}

static inline U_MAYBE_UNUSED void u_strbuf_reserve(u_strbuf_t* b, size_t extra) {
    if (extra >= (size_t)-1 - b->len) {
        fprintf(stderr, "u runtime: allocation size overflow\n");
        abort();
    }
    size_t needed = b->len + extra + 1u;
    if (needed <= b->cap) return;
    size_t new_cap = b->cap ? b->cap : 128u;
    while (new_cap < needed) {
        if (new_cap > (size_t)-1 / 2u) {
            new_cap = needed;
            break;
        }
        new_cap *= 2u;
    }
    if (b->data == b->sbuf) {
        char* heap = (char*)u_alloc(new_cap);
        if (b->len > 0) memcpy(heap, b->sbuf, b->len);
        b->data = heap;
    } else {
        b->data = (char*)u_realloc(b->data, new_cap);
    }
    b->cap = new_cap;
}

static inline U_MAYBE_UNUSED void u_strbuf_append_bytes(u_strbuf_t* b, const char* s, size_t len) {
    if (!b || !s || len == 0) return;
    u_strbuf_reserve(b, len);
    memcpy(b->data + b->len, s, len);
    b->len += len;
    b->data[b->len] = '\0';
}

static inline U_MAYBE_UNUSED void u_strbuf_append_cstr(u_strbuf_t* b, const char* s) {
    if (!b || !s) return;
    u_strbuf_append_bytes(b, s, strlen(s));
}

static inline U_MAYBE_UNUSED void u_strbuf_append_str(u_strbuf_t* b, const u_string_t* s) {
    if (!b || !s || !s->data || s->len == 0) return;
    u_strbuf_append_bytes(b, s->data, s->len);
}

static inline U_MAYBE_UNUSED void u_strbuf_append_i64(u_strbuf_t* b, int64_t n) {
    char tmp[32];
    int len = snprintf(tmp, sizeof(tmp), "%lld", (long long)n);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(tmp)) len = (int)(sizeof(tmp) - 1u);
    u_strbuf_append_bytes(b, tmp, (size_t)len);
}

static inline U_MAYBE_UNUSED void u_strbuf_append_u64(u_strbuf_t* b, uint64_t n) {
    char tmp[32];
    int len = snprintf(tmp, sizeof(tmp), "%llu", (unsigned long long)n);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(tmp)) len = (int)(sizeof(tmp) - 1u);
    u_strbuf_append_bytes(b, tmp, (size_t)len);
}

static inline U_MAYBE_UNUSED void u_strbuf_append_f64(u_strbuf_t* b, double v) {
    char tmp[64];
    int len = snprintf(tmp, sizeof(tmp), "%g", v);
    if (len < 0) len = 0;
    else if ((size_t)len >= sizeof(tmp)) len = (int)(sizeof(tmp) - 1u);
    u_strbuf_append_bytes(b, tmp, (size_t)len);
}

static inline U_MAYBE_UNUSED void u_strbuf_append_char(u_strbuf_t* b, uint32_t c) {
    char tmp[4];
    size_t n = u_encode_utf8(c, tmp);
    u_strbuf_append_bytes(b, tmp, n);
}

static inline U_MAYBE_UNUSED u_string_t u_strbuf_finish(u_strbuf_t* b) {
    size_t len = b->len;
    char* out_buf = (char*)u_alloc(len + 1u);
    if (len > 0) memcpy(out_buf, b->data, len);
    out_buf[len] = '\0';
    if (b->data != b->sbuf) {
        u_dealloc(b->data);
    }
    b->data = b->sbuf;
    b->len = 0;
    b->cap = sizeof(b->sbuf);
    b->sbuf[0] = '\0';
    u_string_t out;
    out.data = out_buf;
    out.len = len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_str_replace(const u_string_t* s, const u_string_t* from, const u_string_t* to) {
    if (!s || !s->data) return u_string_from("");
    if (!from || !from->data || from->len == 0) return u_string_clone(s);
    const char* to_data = (to && to->data) ? to->data : "";
    size_t to_len = (to && to->data) ? to->len : 0;
    size_t count = 0;
    for (size_t i = 0; i + from->len <= s->len; ) {
        if (memcmp(s->data + i, from->data, from->len) == 0) {
            count++;
            i += from->len;
        } else {
            i++;
        }
    }
    if (count == 0) return u_string_clone(s);
    size_t out_len = s->len - count * from->len + count * to_len;
    char* buf = (char*)u_alloc(out_len + 1);
    size_t src = 0;
    size_t dst = 0;
    while (src < s->len) {
        if (src + from->len <= s->len && memcmp(s->data + src, from->data, from->len) == 0) {
            if (to_len > 0) memcpy(buf + dst, to_data, to_len);
            dst += to_len;
            src += from->len;
        } else {
            buf[dst++] = s->data[src++];
        }
    }
    buf[out_len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = out_len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_str_to_upper(const u_string_t* s) {
    if (!s || !s->data || s->len == 0) return u_string_from("");
    char* buf = (char*)u_alloc(s->len + 1);
    for (size_t i = 0; i < s->len; i++) {
        char c = s->data[i];
        buf[i] = (c >= 'a' && c <= 'z') ? (char)(c - ('a' - 'A')) : c;
    }
    buf[s->len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = s->len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_str_to_lower(const u_string_t* s) {
    if (!s || !s->data || s->len == 0) return u_string_from("");
    char* buf = (char*)u_alloc(s->len + 1);
    for (size_t i = 0; i < s->len; i++) {
        char c = s->data[i];
        buf[i] = (c >= 'A' && c <= 'Z') ? (char)(c + ('a' - 'A')) : c;
    }
    buf[s->len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = s->len;
    return out;
}

static inline U_MAYBE_UNUSED u_string_t u_str_slice(const u_string_t* s, int64_t start, int64_t end) {
    if (!s || !s->data) return u_string_from("");
    int64_t len = (int64_t)s->len;
    if (start < 0) start = 0;
    if (end > len) end = len;
    if (start >= end) return u_string_from("");
    size_t out_len = (size_t)(end - start);
    char* buf = (char*)u_alloc(out_len + 1);
    memcpy(buf, s->data + start, out_len);
    buf[out_len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = out_len;
    return out;
}

static inline U_MAYBE_UNUSED int64_t u_str_find(const u_string_t* h, const u_string_t* n) {
    if (!h || !n) return -1;
    if (n->len == 0) return 0;
    if (!h->data || !n->data || n->len > h->len) return -1;
    for (size_t i = 0; i + n->len <= h->len; i++) {
        if (memcmp(h->data + i, n->data, n->len) == 0) return (int64_t)i;
    }
    return -1;
}

static inline U_MAYBE_UNUSED bool u_str_contains(const u_string_t* h, const u_string_t* n) {
    if (!h || !n) return false;
    if (n->len == 0) return true;
    if (!h->data || !n->data || n->len > h->len) return false;
    for (size_t i = 0; i + n->len <= h->len; i++) {
        if (memcmp(h->data + i, n->data, n->len) == 0) return true;
    }
    return false;
}

static inline U_MAYBE_UNUSED bool u_str_starts_with(const u_string_t* s, const u_string_t* p) {
    if (!s || !p) return false;
    if (p->len == 0) return true;
    if (!s->data || !p->data || p->len > s->len) return false;
    return memcmp(s->data, p->data, p->len) == 0;
}

static inline U_MAYBE_UNUSED bool u_str_ends_with(const u_string_t* s, const u_string_t* suf) {
    if (!s || !suf) return false;
    if (suf->len == 0) return true;
    if (!s->data || !suf->data || suf->len > s->len) return false;
    return memcmp(s->data + (s->len - suf->len), suf->data, suf->len) == 0;
}

static U_THREAD_LOCAL bool u__io_last_ok = true;
static U_THREAD_LOCAL int32_t u__io_last_errno = 0;
static inline U_MAYBE_UNUSED bool u_io_last_ok(void) { return u__io_last_ok; }
static inline U_MAYBE_UNUSED int32_t u_io_last_errno(void) { return u__io_last_errno; }

static inline U_MAYBE_UNUSED int u_fseek64(FILE* f, int64_t offset, int origin) {
#ifdef _WIN32
    return _fseeki64(f, offset, origin);
#else
    return fseeko(f, (off_t)offset, origin);
#endif
}

static inline U_MAYBE_UNUSED int64_t u_ftell64(FILE* f) {
#ifdef _WIN32
    return (int64_t)_ftelli64(f);
#else
    return (int64_t)ftello(f);
#endif
}

static inline U_MAYBE_UNUSED u_string_t u_fs_read_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return u_string_from("");
    }
    errno = 0;
    FILE* f = fopen(path->data, "rb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return u_string_from("");
    }
    if (u_fseek64(f, 0, SEEK_END) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return u_string_from("");
    }
    int64_t sz = u_ftell64(f);
    if (sz < 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return u_string_from("");
    }
    if ((uint64_t)sz >= (uint64_t)SIZE_MAX) {
        u__io_last_errno = (int32_t)ERANGE;
        fclose(f);
        return u_string_from("");
    }
    if (u_fseek64(f, 0, SEEK_SET) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return u_string_from("");
    }
    size_t alloc_sz = (size_t)sz;
    char* buf = (char*)u_alloc(alloc_sz + 1);
    size_t nread = alloc_sz > 0 ? fread(buf, 1, alloc_sz, f) : 0;
    int read_err = ferror(f);
    int saved_err = errno;
    fclose(f);
    if (read_err) {
        u_dealloc(buf);
        u__io_last_errno = (int32_t)(saved_err ? saved_err : EIO);
        return u_string_from("");
    }
    buf[nread] = '\0';
    u__io_last_ok = true;
    u__io_last_errno = 0;
    u_string_t out;
    out.data = buf;
    out.len = nread;
    return out;
}

static inline U_MAYBE_UNUSED bool u_fs_write_raw(const u_string_t* path, const u_string_t* content) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data || !content) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    FILE* f = fopen(path->data, "wb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    size_t written = (content->len > 0 && content->data) ? fwrite(content->data, 1, content->len, f) : 0;
    int write_err = (written != content->len) ? (errno ? errno : EIO) : 0;
    errno = 0;
    int rc = fclose(f);
    int close_err = (rc != 0) ? (errno ? errno : EIO) : 0;
    if (write_err || close_err) {
        u__io_last_errno = (int32_t)(write_err ? write_err : close_err);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}

static inline U_MAYBE_UNUSED bool u_fs_append_raw(const u_string_t* path, const u_string_t* content) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data || !content) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    FILE* f = fopen(path->data, "ab");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    size_t written = (content->len > 0 && content->data) ? fwrite(content->data, 1, content->len, f) : 0;
    int write_err = (written != content->len) ? (errno ? errno : EIO) : 0;
    errno = 0;
    int rc = fclose(f);
    int close_err = (rc != 0) ? (errno ? errno : EIO) : 0;
    if (write_err || close_err) {
        u__io_last_errno = (int32_t)(write_err ? write_err : close_err);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}

static inline U_MAYBE_UNUSED bool u_fs_exists(const u_string_t* path) {
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    FILE* f = fopen(path->data, "rb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : ENOENT);
        return false;
    }
    fclose(f);
    u__io_last_errno = 0;
    return true;
}

static inline U_MAYBE_UNUSED bool u_fs_remove(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (remove(path->data) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}

static inline U_MAYBE_UNUSED u_string_t u_io_read_line(void) {
    size_t cap = 64;
    size_t len = 0;
    char* buf = (char*)u_alloc(cap);
    int ch;
    while ((ch = fgetc(stdin)) != EOF && ch != '\n') {
        if (len + 2 >= cap) {
            size_t new_cap = cap * 2;
            char* nb = (char*)u_alloc(new_cap);
            if (len > 0) memcpy(nb, buf, len);
            u_dealloc(buf);
            buf = nb;
            cap = new_cap;
        }
        buf[len++] = (char)ch;
    }
    if (len > 0 && buf[len - 1] == '\r') len--;
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

static inline U_MAYBE_UNUSED void u_io_eprint(const u_string_t* msg) {
    fprintf(stderr, "%s\n", (msg && msg->data) ? msg->data : "");
}

static inline U_MAYBE_UNUSED bool u_env_has(const u_string_t* key) {
    if (!key || !key->data) return false;
    return getenv(key->data) != NULL;
}

static inline U_MAYBE_UNUSED u_string_t u_env_get_raw(const u_string_t* key) {
    if (!key || !key->data) return u_string_from("");
    const char* val = getenv(key->data);
    return u_string_from(val ? val : "");
}

static U_MAYBE_UNUSED int u__argc = 0;
static U_MAYBE_UNUSED char** u__argv = NULL;

static inline U_MAYBE_UNUSED bool u__is_ascii_space(char c) {
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

static inline U_MAYBE_UNUSED u_string_t u_str_trim(const u_string_t* s) {
    if (!s || !s->data || s->len == 0) return u_string_from("");
    size_t start = 0;
    size_t end = s->len;
    while (start < end && u__is_ascii_space(s->data[start])) start++;
    while (end > start && u__is_ascii_space(s->data[end - 1])) end--;
    return u_str_slice(s, (int64_t)start, (int64_t)end);
}

static inline U_MAYBE_UNUSED int64_t u_str_parse_i64(const u_string_t* s) {
    u__io_last_ok = false;
    if (!s || !s->data || s->len == 0) return 0;
    size_t start = 0;
    size_t end = s->len;
    while (start < end && u__is_ascii_space(s->data[start])) start++;
    while (end > start && u__is_ascii_space(s->data[end - 1])) end--;
    if (start == end) return 0;
    const char* p = s->data + start;
    const char* p_end = s->data + end;
    errno = 0;
    char* endp = NULL;
    long long v = strtoll(p, &endp, 10);
    bool ok = (errno == 0 && endp != p && endp == p_end);
    u__io_last_ok = ok;
    return ok ? (int64_t)v : 0;
}

static inline U_MAYBE_UNUSED double u_str_parse_f64(const u_string_t* s) {
    u__io_last_ok = false;
    if (!s || !s->data || s->len == 0) return 0.0;
    size_t start = 0;
    size_t end = s->len;
    while (start < end && u__is_ascii_space(s->data[start])) start++;
    while (end > start && u__is_ascii_space(s->data[end - 1])) end--;
    if (start == end) return 0.0;
    const char* p = s->data + start;
    const char* p_end = s->data + end;
    errno = 0;
    char* endp = NULL;
    double v = strtod(p, &endp);
    bool ok = (errno == 0 && endp != p && endp == p_end);
    u__io_last_ok = ok;
    return ok ? v : 0.0;
}

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif
static inline U_MAYBE_UNUSED int32_t u_proc_exec(const u_string_t* cmd) {
    if (!cmd || !cmd->data) return -1;
#if defined(__wasi__) || (defined(__APPLE__) && defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)
    return -1;
#else
    return (int32_t)system(cmd->data);
#endif
}

static inline U_MAYBE_UNUSED void u_proc_exit(int32_t code) {
    exit((int)code);
}

"#,
        );
        if self.uses_net {
            self.out.push_str(
                r#"#if defined(__wasi__)
/* WASI preview1 has no POSIX BSD sockets; return error stubs */
static inline U_MAYBE_UNUSED int64_t u_net_tcp_listen(const u_string_t* host, int32_t port) {
    (void)host; (void)port;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED int32_t u_net_tcp_local_port(int64_t fd) {
    (void)fd;
    return -1;
}
static inline U_MAYBE_UNUSED int64_t u_net_tcp_accept(int64_t fd) {
    (void)fd;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED int64_t u_net_tcp_connect(const u_string_t* host, int32_t port) {
    (void)host; (void)port;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED int64_t u_net_tcp_write(int64_t fd, const u_string_t* data) {
    (void)fd; (void)data;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED u_string_t u_net_tcp_read(int64_t fd, int64_t max_bytes) {
    (void)fd; (void)max_bytes;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return u_string_from("");
}
static inline U_MAYBE_UNUSED bool u_net_tcp_set_timeout_ms(int64_t fd, int32_t timeout_ms) {
    (void)fd; (void)timeout_ms;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return false;
}
static inline U_MAYBE_UNUSED int64_t u_net_udp_bind(const u_string_t* host, int32_t port) {
    (void)host; (void)port;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED int64_t u_net_udp_send_to(int64_t fd, const u_string_t* host, int32_t port, const u_string_t* data) {
    (void)fd; (void)host; (void)port; (void)data;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return -1;
}
static inline U_MAYBE_UNUSED u_string_t u_net_udp_recv_from(int64_t fd, int64_t max_bytes) {
    (void)fd; (void)max_bytes;
    u__io_last_ok = false; u__io_last_errno = EIO;
    return u_string_from("");
}
static inline U_MAYBE_UNUSED void u_net_tcp_close(int64_t fd) {
    (void)fd;
}
#else
/* Portable TCP/UDP/DNS Networking runtime (Winsock2 / POSIX sockets, IPv4+IPv6 dual-stack) */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET u_sock_t;
#define U_INVALID_SOCK INVALID_SOCKET
typedef int u_socklen_t;
static U_MAYBE_UNUSED int u__wsa_ready = 0;
static inline U_MAYBE_UNUSED void u_net_init(void) {
    if (!u__wsa_ready) {
        WSADATA wsa;
        if (WSAStartup(MAKEWORD(2, 2), &wsa) == 0) {
            u__wsa_ready = 1;
        }
    }
}
static inline U_MAYBE_UNUSED int32_t u_net_last_err(void) {
    int e = WSAGetLastError();
    return (int32_t)(e ? e : EIO);
}
static inline U_MAYBE_UNUSED void u_sock_close_raw(u_sock_t s) { closesocket(s); }
#else
#include <sys/types.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <unistd.h>
#ifndef NI_MAXHOST
#define NI_MAXHOST 1025
#endif
typedef int u_sock_t;
#define U_INVALID_SOCK (-1)
typedef socklen_t u_socklen_t;
static inline U_MAYBE_UNUSED void u_net_init(void) {}
static inline U_MAYBE_UNUSED int32_t u_net_last_err(void) {
    int e = errno;
    return (int32_t)(e ? e : EIO);
}
static inline U_MAYBE_UNUSED void u_sock_close_raw(u_sock_t s) { close(s); }
#endif

static inline U_MAYBE_UNUSED int64_t u_net_tcp_listen(const u_string_t* host, int32_t port) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (port < 0 || port > 65535) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    u_net_init();
    char port_buf[16];
    snprintf(port_buf, sizeof(port_buf), "%d", (int)port);
    const char* node = (host && host->data && host->data[0] != '\0') ? host->data : NULL;
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_PASSIVE;
    struct addrinfo* res = NULL;
    if (getaddrinfo(node, port_buf, &hints, &res) != 0 || !res) {
        u__io_last_errno = u_net_last_err();
        return -1;
    }
    u_sock_t bound = U_INVALID_SOCK;
    int32_t last_err = EIO;
    for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
        u_sock_t s = socket(rp->ai_family, rp->ai_socktype, rp->ai_protocol);
        if (s == U_INVALID_SOCK) {
            last_err = u_net_last_err();
            continue;
        }
        int opt = 1;
        (void)setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char*)&opt, (u_socklen_t)sizeof(opt));
#ifdef IPV6_V6ONLY
        if (rp->ai_family == AF_INET6) {
            int v6only = 0;
            (void)setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, (const char*)&v6only, (u_socklen_t)sizeof(v6only));
        }
#endif
        if (bind(s, rp->ai_addr, (u_socklen_t)rp->ai_addrlen) == 0 && listen(s, 64) == 0) {
            bound = s;
            break;
        }
        last_err = u_net_last_err();
        u_sock_close_raw(s);
    }
    freeaddrinfo(res);
    if (bound == U_INVALID_SOCK) {
        u__io_last_errno = last_err;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)bound;
}

static inline U_MAYBE_UNUSED int32_t u_net_tcp_local_port(int64_t fd) {
    if (fd < 0) return -1;
    struct sockaddr_storage addr;
    u_socklen_t len = (u_socklen_t)sizeof(addr);
    memset(&addr, 0, sizeof(addr));
    if (getsockname((u_sock_t)fd, (struct sockaddr*)&addr, &len) != 0) return -1;
    if (addr.ss_family == AF_INET) {
        struct sockaddr_in sin;
        memcpy(&sin, &addr, sizeof(sin));
        return (int32_t)ntohs(sin.sin_port);
    }
    if (addr.ss_family == AF_INET6) {
        struct sockaddr_in6 sin6;
        memcpy(&sin6, &addr, sizeof(sin6));
        return (int32_t)ntohs(sin6.sin6_port);
    }
    return -1;
}

static inline U_MAYBE_UNUSED int64_t u_net_tcp_accept(int64_t fd) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    u_sock_t c = accept((u_sock_t)fd, NULL, NULL);
    if (c == U_INVALID_SOCK) {
        u__io_last_errno = u_net_last_err();
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)c;
}

static inline U_MAYBE_UNUSED int64_t u_net_tcp_connect(const u_string_t* host, int32_t port) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!host || !host->data || host->data[0] == '\0' || port < 0 || port > 65535) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    u_net_init();
    char port_buf[16];
    snprintf(port_buf, sizeof(port_buf), "%d", (int)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo* res = NULL;
    if (getaddrinfo(host->data, port_buf, &hints, &res) != 0 || !res) {
        u__io_last_errno = u_net_last_err();
        return -1;
    }
    u_sock_t conn = U_INVALID_SOCK;
    int32_t last_err = EIO;
    for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
        u_sock_t s = socket(rp->ai_family, rp->ai_socktype, rp->ai_protocol);
        if (s == U_INVALID_SOCK) {
            last_err = u_net_last_err();
            continue;
        }
        if (connect(s, rp->ai_addr, (u_socklen_t)rp->ai_addrlen) == 0) {
            conn = s;
            break;
        }
        last_err = u_net_last_err();
        u_sock_close_raw(s);
    }
    freeaddrinfo(res);
    if (conn == U_INVALID_SOCK) {
        u__io_last_errno = last_err;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)conn;
}

static inline U_MAYBE_UNUSED int64_t u_net_tcp_write(int64_t fd, const u_string_t* data) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0 || !data) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    size_t sent = 0;
    while (sent < data->len) {
        size_t rem = data->len - sent;
#ifdef _WIN32
        int chunk = rem > 65536u ? 65536 : (int)rem;
        int n = send((u_sock_t)fd, data->data + sent, chunk, 0);
#else
        ssize_t n = send((u_sock_t)fd, data->data + sent, rem, 0);
#endif
        if (n <= 0) {
            u__io_last_errno = u_net_last_err();
            return -1;
        }
        sent += (size_t)n;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)sent;
}

static inline U_MAYBE_UNUSED u_string_t u_net_tcp_read(int64_t fd, int64_t max_bytes) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0 || max_bytes <= 0 || (uint64_t)max_bytes >= (uint64_t)SIZE_MAX) {
        u__io_last_errno = EINVAL;
        return u_string_from("");
    }
    size_t cap = (size_t)max_bytes;
    char* buf = (char*)u_alloc(cap + 1);
#ifdef _WIN32
    int req = cap > 65536u ? 65536 : (int)cap;
    int n = recv((u_sock_t)fd, buf, req, 0);
#else
    ssize_t n = recv((u_sock_t)fd, buf, cap, 0);
#endif
    if (n < 0) {
        u__io_last_errno = u_net_last_err();
        u_dealloc(buf);
        return u_string_from("");
    }
    buf[(size_t)n] = '\0';
    u__io_last_ok = true;
    u__io_last_errno = 0;
    u_string_t out;
    out.data = buf;
    out.len = (size_t)n;
    return out;
}

static inline U_MAYBE_UNUSED bool u_net_tcp_set_timeout_ms(int64_t fd, int32_t timeout_ms) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0 || timeout_ms < 0) {
        u__io_last_errno = EINVAL;
        return false;
    }
#ifdef _WIN32
    DWORD tv = (DWORD)timeout_ms;
    int r1 = setsockopt((u_sock_t)fd, SOL_SOCKET, SO_RCVTIMEO, (const char*)&tv, (u_socklen_t)sizeof(tv));
    int r2 = setsockopt((u_sock_t)fd, SOL_SOCKET, SO_SNDTIMEO, (const char*)&tv, (u_socklen_t)sizeof(tv));
#else
    struct timeval tv;
    tv.tv_sec = (time_t)(timeout_ms / 1000);
    tv.tv_usec = (suseconds_t)((timeout_ms % 1000) * 1000);
    int r1 = setsockopt((u_sock_t)fd, SOL_SOCKET, SO_RCVTIMEO, (const void*)&tv, (u_socklen_t)sizeof(tv));
    int r2 = setsockopt((u_sock_t)fd, SOL_SOCKET, SO_SNDTIMEO, (const void*)&tv, (u_socklen_t)sizeof(tv));
#endif
    if (r1 != 0 || r2 != 0) {
        u__io_last_errno = u_net_last_err();
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}

static inline U_MAYBE_UNUSED int64_t u_net_udp_bind(const u_string_t* host, int32_t port) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (port < 0 || port > 65535) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    u_net_init();
    char port_buf[16];
    snprintf(port_buf, sizeof(port_buf), "%d", (int)port);
    const char* node = (host && host->data && host->data[0] != '\0') ? host->data : NULL;
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_flags = AI_PASSIVE;
    struct addrinfo* res = NULL;
    if (getaddrinfo(node, port_buf, &hints, &res) != 0 || !res) {
        u__io_last_errno = u_net_last_err();
        return -1;
    }
    u_sock_t bound = U_INVALID_SOCK;
    int32_t last_err = EIO;
    for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
        u_sock_t s = socket(rp->ai_family, rp->ai_socktype, rp->ai_protocol);
        if (s == U_INVALID_SOCK) {
            last_err = u_net_last_err();
            continue;
        }
#ifdef IPV6_V6ONLY
        if (rp->ai_family == AF_INET6) {
            int v6only = 0;
            (void)setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, (const char*)&v6only, (u_socklen_t)sizeof(v6only));
        }
#endif
        if (bind(s, rp->ai_addr, (u_socklen_t)rp->ai_addrlen) == 0) {
            bound = s;
            break;
        }
        last_err = u_net_last_err();
        u_sock_close_raw(s);
    }
    freeaddrinfo(res);
    if (bound == U_INVALID_SOCK) {
        u__io_last_errno = last_err;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)bound;
}

static inline U_MAYBE_UNUSED int64_t u_net_udp_send_to(int64_t fd, const u_string_t* host, int32_t port, const u_string_t* data) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0 || !host || !host->data || host->data[0] == '\0' || !data || port < 0 || port > 65535) {
        u__io_last_errno = EINVAL;
        return -1;
    }
#ifdef _WIN32
    if (data->len > 2147483647u) {
        u__io_last_errno = EINVAL;
        return -1;
    }
#endif
    u_net_init();
    char port_buf[16];
    snprintf(port_buf, sizeof(port_buf), "%d", (int)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    struct addrinfo* res = NULL;
    if (getaddrinfo(host->data, port_buf, &hints, &res) != 0 || !res) {
        u__io_last_errno = u_net_last_err();
        return -1;
    }
    int sock_family = AF_UNSPEC;
    struct sockaddr_storage local_addr;
    u_socklen_t local_len = (u_socklen_t)sizeof(local_addr);
    memset(&local_addr, 0, sizeof(local_addr));
    if (getsockname((u_sock_t)fd, (struct sockaddr*)&local_addr, &local_len) == 0) {
        sock_family = (int)local_addr.ss_family;
    }
    const char* payload = data->data ? data->data : "";
    int64_t result = -1;
    int32_t last_err = EIO;
    for (int pass = 0; pass < 2 && result < 0; pass++) {
        for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
            if (pass == 0 && sock_family != AF_UNSPEC && rp->ai_family != sock_family) continue;
            if (pass == 1 && sock_family != AF_UNSPEC && rp->ai_family == sock_family) continue;
#ifdef _WIN32
            int n = sendto((u_sock_t)fd, payload, (int)data->len, 0, rp->ai_addr, (u_socklen_t)rp->ai_addrlen);
#else
            ssize_t n = sendto((u_sock_t)fd, payload, data->len, 0, rp->ai_addr, (u_socklen_t)rp->ai_addrlen);
#endif
            if (n >= 0) {
                result = (int64_t)n;
                break;
            }
            last_err = u_net_last_err();
        }
    }
    freeaddrinfo(res);
    if (result < 0) {
        u__io_last_errno = last_err;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return result;
}

static inline U_MAYBE_UNUSED u_string_t u_net_udp_recv_from(int64_t fd, int64_t max_bytes) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (fd < 0 || max_bytes <= 0 || (uint64_t)max_bytes >= (uint64_t)SIZE_MAX) {
        u__io_last_errno = EINVAL;
        return u_string_from("");
    }
#ifdef _WIN32
    if ((uint64_t)max_bytes > 2147483647ULL) {
        u__io_last_errno = EINVAL;
        return u_string_from("");
    }
#endif
    size_t cap = (size_t)max_bytes;
    char* buf = (char*)u_alloc(cap + 1);
#ifdef _WIN32
    int n = recvfrom((u_sock_t)fd, buf, (int)cap, 0, NULL, NULL);
#else
    ssize_t n = recvfrom((u_sock_t)fd, buf, cap, 0, NULL, NULL);
#endif
    if (n < 0) {
        u__io_last_errno = u_net_last_err();
        u_dealloc(buf);
        return u_string_from("");
    }
    buf[(size_t)n] = '\0';
    u__io_last_ok = true;
    u__io_last_errno = 0;
    u_string_t out;
    out.data = buf;
    out.len = (size_t)n;
    return out;
}

static inline U_MAYBE_UNUSED void u_net_tcp_close(int64_t fd) {
    if (fd >= 0) u_sock_close_raw((u_sock_t)fd);
}
#endif

"#,
            );
        }
        if self.uses_fs_os {
            self.out.push_str(
                r#"/* Extended portable filesystem metadata and directory helpers */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <direct.h>
static inline U_MAYBE_UNUSED bool u_fs_create_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (_mkdir(path->data) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_remove_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (_rmdir(path->data) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_rename_raw(const u_string_t* from, const u_string_t* to) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!from || !from->data || !to || !to->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    if (!MoveFileExA(from->data, to->data, MOVEFILE_REPLACE_EXISTING)) {
        DWORD err = GetLastError();
        u__io_last_errno = (int32_t)((err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) ? ENOENT : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_is_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    DWORD attrs = GetFileAttributesA(path->data);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        DWORD err = GetLastError();
        u__io_last_errno = (int32_t)((err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) ? ENOENT : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
}
static inline U_MAYBE_UNUSED bool u_fs_is_file_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    DWORD attrs = GetFileAttributesA(path->data);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        DWORD err = GetLastError();
        u__io_last_errno = (int32_t)((err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) ? ENOENT : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
}
static inline U_MAYBE_UNUSED int64_t u_fs_file_size_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    WIN32_FILE_ATTRIBUTE_DATA info;
    if (!GetFileAttributesExA(path->data, GetFileExInfoStandard, &info)) {
        DWORD err = GetLastError();
        u__io_last_errno = (int32_t)((err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) ? ENOENT : EIO);
        return -1;
    }
    if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
        u__io_last_errno = EISDIR;
        return -1;
    }
    uint64_t sz = ((uint64_t)info.nFileSizeHigh << 32) | (uint64_t)info.nFileSizeLow;
    if (sz > (uint64_t)INT64_MAX) {
        u__io_last_errno = ERANGE;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)sz;
}
#else
#include <sys/stat.h>
#include <dirent.h>
#include <unistd.h>
static inline U_MAYBE_UNUSED bool u_fs_create_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (mkdir(path->data, 0755) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_remove_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (rmdir(path->data) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_rename_raw(const u_string_t* from, const u_string_t* to) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!from || !from->data || !to || !to->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    if (rename(from->data, to->data) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}
static inline U_MAYBE_UNUSED bool u_fs_is_dir_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    struct stat st;
    errno = 0;
    if (stat(path->data, &st) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : ENOENT);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return S_ISDIR(st.st_mode);
}
static inline U_MAYBE_UNUSED bool u_fs_is_file_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    struct stat st;
    errno = 0;
    if (stat(path->data, &st) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : ENOENT);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return S_ISREG(st.st_mode);
}
static inline U_MAYBE_UNUSED int64_t u_fs_file_size_raw(const u_string_t* path) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return -1;
    }
    struct stat st;
    errno = 0;
    if (stat(path->data, &st) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : ENOENT);
        return -1;
    }
    if (S_ISDIR(st.st_mode)) {
        u__io_last_errno = EISDIR;
        return -1;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return (int64_t)st.st_size;
}
#endif

"#,
            );
        }
        if self.uses_crypto_rand {
            self.out.push_str(
                r#"#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
typedef LONG (WINAPI *u_bcrypt_gen_random_fn)(PVOID, PUCHAR, ULONG, ULONG);
static U_MAYBE_UNUSED u_bcrypt_gen_random_fn u__bcrypt_gen_random = NULL;
static U_MAYBE_UNUSED int u__bcrypt_tried = 0;
#endif

"#,
            );
        }
        if self.uses_sys_time {
            self.out.push_str(
                r#"/* Portable millisecond wall-clock time & sleep helpers */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
static inline U_MAYBE_UNUSED int64_t u_time_now_ms(void) {
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    uint64_t t = ((uint64_t)ft.dwHighDateTime << 32) | (uint64_t)ft.dwLowDateTime;
    /* Convert Windows 100ns ticks since 1601-01-01 to Unix epoch milliseconds */
    return (int64_t)((t - 116444736000000000ULL) / 10000ULL);
}
static inline U_MAYBE_UNUSED int64_t u_time_monotonic_ms(void) {
    LARGE_INTEGER freq, counter;
    if (QueryPerformanceFrequency(&freq) && QueryPerformanceCounter(&counter) && freq.QuadPart > 0) {
        int64_t sec = counter.QuadPart / freq.QuadPart;
        int64_t rem = counter.QuadPart % freq.QuadPart;
        return sec * 1000LL + (rem * 1000LL) / freq.QuadPart;
    }
    return (int64_t)GetTickCount64();
}
static inline U_MAYBE_UNUSED void u_time_sleep_ms(int64_t ms) {
    if (ms > 0) Sleep((DWORD)ms);
}
#else
#include <time.h>
static inline U_MAYBE_UNUSED int64_t u_time_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000LL + (int64_t)(ts.tv_nsec / 1000000L);
}
static inline U_MAYBE_UNUSED int64_t u_time_monotonic_ms(void) {
#if defined(__wasi__) || !defined(CLOCK_MONOTONIC)
    return 0;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (int64_t)ts.tv_sec * 1000LL + (int64_t)(ts.tv_nsec / 1000000L);
#endif
}
static inline U_MAYBE_UNUSED void u_time_sleep_ms(int64_t ms) {
    if (ms <= 0) return;
    struct timespec ts;
    ts.tv_sec = (time_t)(ms / 1000LL);
    ts.tv_nsec = (long)((ms % 1000LL) * 1000000LL);
    nanosleep(&ts, NULL);
}
#endif

"#,
            );
        }
        if self.uses_sync {
            self.out.push_str(
                r#"/* Portable user-facing concurrency primitives: Mutex, RwLock, ChannelI64, ChannelString, AtomicI64 */
static inline U_MAYBE_UNUSED int64_t u_sync_ptr_to_handle(void* p) {
    return (int64_t)(intptr_t)p;
}
static inline U_MAYBE_UNUSED void* u_sync_handle_to_ptr(int64_t h) {
    if (h == 0) return NULL;
    return (void*)(intptr_t)h;
}

#if defined(__wasi__)
/* Single-threaded WASI stubs (no OS threads or blocking waits) */
typedef struct { bool locked; } u_sync_mutex_t;
typedef struct { int32_t state; } u_sync_rwlock_t;
typedef struct { int dummy; } u_sync_lock_t;
typedef struct { int dummy; } u_sync_cond_t;
typedef struct { int64_t value; } u_sync_atomic_i64_t;

static inline U_MAYBE_UNUSED void u_sync_lock_init(u_sync_lock_t* l) { (void)l; }
static inline U_MAYBE_UNUSED void u_sync_lock_destroy(u_sync_lock_t* l) { (void)l; }
static inline U_MAYBE_UNUSED void u_sync_lock_acquire(u_sync_lock_t* l) { (void)l; }
static inline U_MAYBE_UNUSED void u_sync_lock_release(u_sync_lock_t* l) { (void)l; }
static inline U_MAYBE_UNUSED void u_sync_cond_init(u_sync_cond_t* c) { (void)c; }
static inline U_MAYBE_UNUSED void u_sync_cond_destroy(u_sync_cond_t* c) { (void)c; }
static inline U_MAYBE_UNUSED void u_sync_cond_wait(u_sync_cond_t* c, u_sync_lock_t* l) { (void)c; (void)l; }
static inline U_MAYBE_UNUSED void u_sync_cond_signal(u_sync_cond_t* c) { (void)c; }
static inline U_MAYBE_UNUSED void u_sync_cond_broadcast(u_sync_cond_t* c) { (void)c; }

static inline U_MAYBE_UNUSED int64_t u_sync_mutex_new(void) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_alloc(sizeof(u_sync_mutex_t));
    m->locked = false;
    return u_sync_ptr_to_handle(m);
}
static inline U_MAYBE_UNUSED void u_sync_mutex_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) m->locked = true;
}
static inline U_MAYBE_UNUSED bool u_sync_mutex_try_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (!m || m->locked) return false;
    m->locked = true;
    return true;
}
static inline U_MAYBE_UNUSED void u_sync_mutex_unlock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) m->locked = false;
}
static inline U_MAYBE_UNUSED void u_sync_mutex_destroy(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) u_dealloc(m);
}

static inline U_MAYBE_UNUSED int64_t u_sync_rwlock_new(void) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_alloc(sizeof(u_sync_rwlock_t));
    rw->state = 0;
    return u_sync_ptr_to_handle(rw);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw && rw->state >= 0) rw->state++;
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (!rw || rw->state < 0) return false;
    rw->state++;
    return true;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw && rw->state > 0) rw->state--;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw && rw->state == 0) rw->state = -1;
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (!rw || rw->state != 0) return false;
    rw->state = -1;
    return true;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw && rw->state < 0) rw->state = 0;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_destroy(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) u_dealloc(rw);
}

static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_new(int64_t initial) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_alloc(sizeof(u_sync_atomic_i64_t));
    a->value = initial;
    return u_sync_ptr_to_handle(a);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_load(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    return a ? a->value : 0;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_store(int64_t h, int64_t val) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) a->value = val;
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_fetch_add(int64_t h, int64_t delta) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return 0;
    int64_t prev = a->value;
    a->value = u_wrap_add_i64(prev, delta);
    return prev;
}
static inline U_MAYBE_UNUSED bool u_sync_atomic_i64_compare_exchange(int64_t h, int64_t expected, int64_t desired) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a || a->value != expected) return false;
    a->value = desired;
    return true;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_destroy(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) u_dealloc(a);
}

#elif defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

typedef struct { SRWLOCK lock; } u_sync_mutex_t;
typedef struct { SRWLOCK lock; } u_sync_rwlock_t;
typedef struct { SRWLOCK lock; } u_sync_lock_t;
typedef struct { CONDITION_VARIABLE cv; } u_sync_cond_t;
typedef struct { volatile LONG64 value; } u_sync_atomic_i64_t;

static inline U_MAYBE_UNUSED void u_sync_lock_init(u_sync_lock_t* l) { InitializeSRWLock(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_lock_destroy(u_sync_lock_t* l) { (void)l; }
static inline U_MAYBE_UNUSED void u_sync_lock_acquire(u_sync_lock_t* l) { AcquireSRWLockExclusive(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_lock_release(u_sync_lock_t* l) { ReleaseSRWLockExclusive(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_cond_init(u_sync_cond_t* c) { InitializeConditionVariable(&c->cv); }
static inline U_MAYBE_UNUSED void u_sync_cond_destroy(u_sync_cond_t* c) { (void)c; }
static inline U_MAYBE_UNUSED void u_sync_cond_wait(u_sync_cond_t* c, u_sync_lock_t* l) {
    (void)SleepConditionVariableSRW(&c->cv, &l->lock, INFINITE, 0);
}
static inline U_MAYBE_UNUSED void u_sync_cond_signal(u_sync_cond_t* c) { WakeConditionVariable(&c->cv); }
static inline U_MAYBE_UNUSED void u_sync_cond_broadcast(u_sync_cond_t* c) { WakeAllConditionVariable(&c->cv); }

static inline U_MAYBE_UNUSED int64_t u_sync_mutex_new(void) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_alloc(sizeof(u_sync_mutex_t));
    InitializeSRWLock(&m->lock);
    return u_sync_ptr_to_handle(m);
}
static inline U_MAYBE_UNUSED void u_sync_mutex_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) AcquireSRWLockExclusive(&m->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_mutex_try_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    return m ? (TryAcquireSRWLockExclusive(&m->lock) != 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_mutex_unlock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) ReleaseSRWLockExclusive(&m->lock);
}
static inline U_MAYBE_UNUSED void u_sync_mutex_destroy(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) u_dealloc(m);
}

static inline U_MAYBE_UNUSED int64_t u_sync_rwlock_new(void) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_alloc(sizeof(u_sync_rwlock_t));
    InitializeSRWLock(&rw->lock);
    return u_sync_ptr_to_handle(rw);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) AcquireSRWLockShared(&rw->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    return rw ? (TryAcquireSRWLockShared(&rw->lock) != 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) ReleaseSRWLockShared(&rw->lock);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) AcquireSRWLockExclusive(&rw->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    return rw ? (TryAcquireSRWLockExclusive(&rw->lock) != 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) ReleaseSRWLockExclusive(&rw->lock);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_destroy(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) u_dealloc(rw);
}

static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_new(int64_t initial) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_alloc(sizeof(u_sync_atomic_i64_t));
    a->value = (LONG64)initial;
    return u_sync_ptr_to_handle(a);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_load(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    return a ? (int64_t)InterlockedCompareExchange64(&a->value, 0, 0) : 0;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_store(int64_t h, int64_t val) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) (void)InterlockedExchange64(&a->value, (LONG64)val);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_fetch_add(int64_t h, int64_t delta) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    return a ? (int64_t)InterlockedExchangeAdd64(&a->value, (LONG64)delta) : 0;
}
static inline U_MAYBE_UNUSED bool u_sync_atomic_i64_compare_exchange(int64_t h, int64_t expected, int64_t desired) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return false;
    return InterlockedCompareExchange64(&a->value, (LONG64)desired, (LONG64)expected) == (LONG64)expected;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_destroy(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) u_dealloc(a);
}

#else
#include <pthread.h>

typedef struct { pthread_mutex_t lock; } u_sync_mutex_t;
typedef struct { pthread_rwlock_t lock; } u_sync_rwlock_t;
typedef struct { pthread_mutex_t lock; } u_sync_lock_t;
typedef struct { pthread_cond_t cv; } u_sync_cond_t;
#if defined(__GNUC__) || defined(__clang__)
typedef struct { int64_t value; } u_sync_atomic_i64_t;
#else
typedef struct { pthread_mutex_t lock; int64_t value; } u_sync_atomic_i64_t;
#endif

static inline U_MAYBE_UNUSED void u_sync_lock_init(u_sync_lock_t* l) { pthread_mutex_init(&l->lock, NULL); }
static inline U_MAYBE_UNUSED void u_sync_lock_destroy(u_sync_lock_t* l) { pthread_mutex_destroy(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_lock_acquire(u_sync_lock_t* l) { pthread_mutex_lock(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_lock_release(u_sync_lock_t* l) { pthread_mutex_unlock(&l->lock); }
static inline U_MAYBE_UNUSED void u_sync_cond_init(u_sync_cond_t* c) { pthread_cond_init(&c->cv, NULL); }
static inline U_MAYBE_UNUSED void u_sync_cond_destroy(u_sync_cond_t* c) { pthread_cond_destroy(&c->cv); }
static inline U_MAYBE_UNUSED void u_sync_cond_wait(u_sync_cond_t* c, u_sync_lock_t* l) {
    pthread_cond_wait(&c->cv, &l->lock);
}
static inline U_MAYBE_UNUSED void u_sync_cond_signal(u_sync_cond_t* c) { pthread_cond_signal(&c->cv); }
static inline U_MAYBE_UNUSED void u_sync_cond_broadcast(u_sync_cond_t* c) { pthread_cond_broadcast(&c->cv); }

static inline U_MAYBE_UNUSED int64_t u_sync_mutex_new(void) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_alloc(sizeof(u_sync_mutex_t));
    if (pthread_mutex_init(&m->lock, NULL) != 0) {
        u_dealloc(m);
        return 0;
    }
    return u_sync_ptr_to_handle(m);
}
static inline U_MAYBE_UNUSED void u_sync_mutex_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) pthread_mutex_lock(&m->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_mutex_try_lock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    return m ? (pthread_mutex_trylock(&m->lock) == 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_mutex_unlock(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (m) pthread_mutex_unlock(&m->lock);
}
static inline U_MAYBE_UNUSED void u_sync_mutex_destroy(int64_t h) {
    u_sync_mutex_t* m = (u_sync_mutex_t*)u_sync_handle_to_ptr(h);
    if (!m) return;
    pthread_mutex_destroy(&m->lock);
    u_dealloc(m);
}

static inline U_MAYBE_UNUSED int64_t u_sync_rwlock_new(void) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_alloc(sizeof(u_sync_rwlock_t));
    if (pthread_rwlock_init(&rw->lock, NULL) != 0) {
        u_dealloc(rw);
        return 0;
    }
    return u_sync_ptr_to_handle(rw);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) pthread_rwlock_rdlock(&rw->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_read_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    return rw ? (pthread_rwlock_tryrdlock(&rw->lock) == 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_read_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) pthread_rwlock_unlock(&rw->lock);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) pthread_rwlock_wrlock(&rw->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_rwlock_try_write_lock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    return rw ? (pthread_rwlock_trywrlock(&rw->lock) == 0) : false;
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_write_unlock(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (rw) pthread_rwlock_unlock(&rw->lock);
}
static inline U_MAYBE_UNUSED void u_sync_rwlock_destroy(int64_t h) {
    u_sync_rwlock_t* rw = (u_sync_rwlock_t*)u_sync_handle_to_ptr(h);
    if (!rw) return;
    pthread_rwlock_destroy(&rw->lock);
    u_dealloc(rw);
}

#if defined(__GNUC__) || defined(__clang__)
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_new(int64_t initial) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_alloc(sizeof(u_sync_atomic_i64_t));
    a->value = initial;
    return u_sync_ptr_to_handle(a);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_load(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    return a ? __atomic_load_n(&a->value, __ATOMIC_SEQ_CST) : 0;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_store(int64_t h, int64_t val) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) __atomic_store_n(&a->value, val, __ATOMIC_SEQ_CST);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_fetch_add(int64_t h, int64_t delta) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    return a ? __atomic_fetch_add(&a->value, delta, __ATOMIC_SEQ_CST) : 0;
}
static inline U_MAYBE_UNUSED bool u_sync_atomic_i64_compare_exchange(int64_t h, int64_t expected, int64_t desired) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return false;
    int64_t exp = expected;
    return __atomic_compare_exchange_n(&a->value, &exp, desired, false, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_destroy(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (a) u_dealloc(a);
}
#else
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_new(int64_t initial) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_alloc(sizeof(u_sync_atomic_i64_t));
    if (pthread_mutex_init(&a->lock, NULL) != 0) {
        u_dealloc(a);
        return 0;
    }
    a->value = initial;
    return u_sync_ptr_to_handle(a);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_load(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return 0;
    pthread_mutex_lock(&a->lock);
    int64_t v = a->value;
    pthread_mutex_unlock(&a->lock);
    return v;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_store(int64_t h, int64_t val) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return;
    pthread_mutex_lock(&a->lock);
    a->value = val;
    pthread_mutex_unlock(&a->lock);
}
static inline U_MAYBE_UNUSED int64_t u_sync_atomic_i64_fetch_add(int64_t h, int64_t delta) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return 0;
    pthread_mutex_lock(&a->lock);
    int64_t prev = a->value;
    a->value = u_wrap_add_i64(prev, delta);
    pthread_mutex_unlock(&a->lock);
    return prev;
}
static inline U_MAYBE_UNUSED bool u_sync_atomic_i64_compare_exchange(int64_t h, int64_t expected, int64_t desired) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return false;
    pthread_mutex_lock(&a->lock);
    bool ok = (a->value == expected);
    if (ok) a->value = desired;
    pthread_mutex_unlock(&a->lock);
    return ok;
}
static inline U_MAYBE_UNUSED void u_sync_atomic_i64_destroy(int64_t h) {
    u_sync_atomic_i64_t* a = (u_sync_atomic_i64_t*)u_sync_handle_to_ptr(h);
    if (!a) return;
    pthread_mutex_destroy(&a->lock);
    u_dealloc(a);
}
#endif
#endif

/* Bounded FIFO MPMC channel for i64 */
typedef struct {
    u_sync_lock_t lock;
    u_sync_cond_t not_empty;
    u_sync_cond_t not_full;
    int64_t* buf;
    size_t cap;
    size_t head;
    size_t tail;
    size_t count;
    bool closed;
} u_sync_chan_i64_t;

static inline U_MAYBE_UNUSED int64_t u_sync_chan_i64_new(int64_t capacity) {
    if (capacity <= 0) return 0;
    size_t cap = (size_t)capacity;
    if (cap > (size_t)-1 / sizeof(int64_t)) return 0;
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_alloc(sizeof(u_sync_chan_i64_t));
    ch->buf = (int64_t*)u_alloc(cap * sizeof(int64_t));
    ch->cap = cap;
    ch->head = 0;
    ch->tail = 0;
    ch->count = 0;
    ch->closed = false;
    u_sync_lock_init(&ch->lock);
    u_sync_cond_init(&ch->not_empty);
    u_sync_cond_init(&ch->not_full);
    return u_sync_ptr_to_handle(ch);
}
static inline U_MAYBE_UNUSED bool u_sync_chan_i64_send(int64_t h, int64_t value) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return false;
    u_sync_lock_acquire(&ch->lock);
#if defined(__wasi__)
    if (ch->closed || ch->count == ch->cap) {
        u_sync_lock_release(&ch->lock);
        return false;
    }
#else
    while (!ch->closed && ch->count == ch->cap) {
        u_sync_cond_wait(&ch->not_full, &ch->lock);
    }
    if (ch->closed) {
        u_sync_lock_release(&ch->lock);
        return false;
    }
#endif
    ch->buf[ch->tail] = value;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->count++;
    u_sync_cond_signal(&ch->not_empty);
    u_sync_lock_release(&ch->lock);
    return true;
}
static inline U_MAYBE_UNUSED bool u_sync_chan_i64_try_send(int64_t h, int64_t value) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return false;
    u_sync_lock_acquire(&ch->lock);
    if (ch->closed || ch->count == ch->cap) {
        u_sync_lock_release(&ch->lock);
        return false;
    }
    ch->buf[ch->tail] = value;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->count++;
    u_sync_cond_signal(&ch->not_empty);
    u_sync_lock_release(&ch->lock);
    return true;
}
static inline U_MAYBE_UNUSED int64_t u_sync_chan_i64_recv(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) { u__io_last_ok = false; return 0; }
    u_sync_lock_acquire(&ch->lock);
#if !defined(__wasi__)
    while (ch->count == 0 && !ch->closed) {
        u_sync_cond_wait(&ch->not_empty, &ch->lock);
    }
#endif
    if (ch->count == 0) {
        u_sync_lock_release(&ch->lock);
        u__io_last_ok = false;
        return 0;
    }
    int64_t val = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->count--;
    u_sync_cond_signal(&ch->not_full);
    u_sync_lock_release(&ch->lock);
    u__io_last_ok = true;
    return val;
}
static inline U_MAYBE_UNUSED int64_t u_sync_chan_i64_try_recv(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) { u__io_last_ok = false; return 0; }
    u_sync_lock_acquire(&ch->lock);
    if (ch->count == 0) {
        u_sync_lock_release(&ch->lock);
        u__io_last_ok = false;
        return 0;
    }
    int64_t val = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->count--;
    u_sync_cond_signal(&ch->not_full);
    u_sync_lock_release(&ch->lock);
    u__io_last_ok = true;
    return val;
}
static inline U_MAYBE_UNUSED void u_sync_chan_i64_close(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return;
    u_sync_lock_acquire(&ch->lock);
    ch->closed = true;
    u_sync_cond_broadcast(&ch->not_empty);
    u_sync_cond_broadcast(&ch->not_full);
    u_sync_lock_release(&ch->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_chan_i64_is_closed(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return true;
    u_sync_lock_acquire(&ch->lock);
    bool closed = ch->closed;
    u_sync_lock_release(&ch->lock);
    return closed;
}
static inline U_MAYBE_UNUSED int64_t u_sync_chan_i64_len(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return 0;
    u_sync_lock_acquire(&ch->lock);
    int64_t n = (int64_t)ch->count;
    u_sync_lock_release(&ch->lock);
    return n;
}
static inline U_MAYBE_UNUSED void u_sync_chan_i64_destroy(int64_t h) {
    u_sync_chan_i64_t* ch = (u_sync_chan_i64_t*)u_sync_handle_to_ptr(h);
    if (!ch) return;
    u_sync_cond_destroy(&ch->not_empty);
    u_sync_cond_destroy(&ch->not_full);
    u_sync_lock_destroy(&ch->lock);
    u_dealloc(ch->buf);
    u_dealloc(ch);
}

/* Bounded FIFO MPMC channel for owned Strings */
typedef struct {
    u_sync_lock_t lock;
    u_sync_cond_t not_empty;
    u_sync_cond_t not_full;
    u_string_t* buf;
    size_t cap;
    size_t head;
    size_t tail;
    size_t count;
    bool closed;
} u_sync_chan_str_t;

static inline U_MAYBE_UNUSED int64_t u_sync_chan_str_new(int64_t capacity) {
    if (capacity <= 0) return 0;
    size_t cap = (size_t)capacity;
    if (cap > (size_t)-1 / sizeof(u_string_t)) return 0;
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_alloc(sizeof(u_sync_chan_str_t));
    ch->buf = (u_string_t*)u_alloc(cap * sizeof(u_string_t));
    memset(ch->buf, 0, cap * sizeof(u_string_t));
    ch->cap = cap;
    ch->head = 0;
    ch->tail = 0;
    ch->count = 0;
    ch->closed = false;
    u_sync_lock_init(&ch->lock);
    u_sync_cond_init(&ch->not_empty);
    u_sync_cond_init(&ch->not_full);
    return u_sync_ptr_to_handle(ch);
}
static inline U_MAYBE_UNUSED bool u_sync_chan_str_send(int64_t h, const u_string_t* value) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return false;
    u_string_t copy = u_string_clone(value);
    u_sync_lock_acquire(&ch->lock);
#if defined(__wasi__)
    if (ch->closed || ch->count == ch->cap) {
        u_sync_lock_release(&ch->lock);
        u_string_drop(&copy);
        return false;
    }
#else
    while (!ch->closed && ch->count == ch->cap) {
        u_sync_cond_wait(&ch->not_full, &ch->lock);
    }
    if (ch->closed) {
        u_sync_lock_release(&ch->lock);
        u_string_drop(&copy);
        return false;
    }
#endif
    ch->buf[ch->tail] = copy;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->count++;
    u_sync_cond_signal(&ch->not_empty);
    u_sync_lock_release(&ch->lock);
    return true;
}
static inline U_MAYBE_UNUSED bool u_sync_chan_str_try_send(int64_t h, const u_string_t* value) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return false;
    u_sync_lock_acquire(&ch->lock);
    if (ch->closed || ch->count == ch->cap) {
        u_sync_lock_release(&ch->lock);
        return false;
    }
    ch->buf[ch->tail] = u_string_clone(value);
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->count++;
    u_sync_cond_signal(&ch->not_empty);
    u_sync_lock_release(&ch->lock);
    return true;
}
static inline U_MAYBE_UNUSED u_string_t u_sync_chan_str_recv(int64_t h) {
    u_string_t empty = { NULL, 0 };
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) { u__io_last_ok = false; return empty; }
    u_sync_lock_acquire(&ch->lock);
#if !defined(__wasi__)
    while (ch->count == 0 && !ch->closed) {
        u_sync_cond_wait(&ch->not_empty, &ch->lock);
    }
#endif
    if (ch->count == 0) {
        u_sync_lock_release(&ch->lock);
        u__io_last_ok = false;
        return empty;
    }
    u_string_t val = ch->buf[ch->head];
    ch->buf[ch->head].data = NULL;
    ch->buf[ch->head].len = 0;
    ch->head = (ch->head + 1) % ch->cap;
    ch->count--;
    u_sync_cond_signal(&ch->not_full);
    u_sync_lock_release(&ch->lock);
    u__io_last_ok = true;
    return val;
}
static inline U_MAYBE_UNUSED u_string_t u_sync_chan_str_try_recv(int64_t h) {
    u_string_t empty = { NULL, 0 };
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) { u__io_last_ok = false; return empty; }
    u_sync_lock_acquire(&ch->lock);
    if (ch->count == 0) {
        u_sync_lock_release(&ch->lock);
        u__io_last_ok = false;
        return empty;
    }
    u_string_t val = ch->buf[ch->head];
    ch->buf[ch->head].data = NULL;
    ch->buf[ch->head].len = 0;
    ch->head = (ch->head + 1) % ch->cap;
    ch->count--;
    u_sync_cond_signal(&ch->not_full);
    u_sync_lock_release(&ch->lock);
    u__io_last_ok = true;
    return val;
}
static inline U_MAYBE_UNUSED void u_sync_chan_str_close(int64_t h) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return;
    u_sync_lock_acquire(&ch->lock);
    ch->closed = true;
    u_sync_cond_broadcast(&ch->not_empty);
    u_sync_cond_broadcast(&ch->not_full);
    u_sync_lock_release(&ch->lock);
}
static inline U_MAYBE_UNUSED bool u_sync_chan_str_is_closed(int64_t h) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return true;
    u_sync_lock_acquire(&ch->lock);
    bool closed = ch->closed;
    u_sync_lock_release(&ch->lock);
    return closed;
}
static inline U_MAYBE_UNUSED int64_t u_sync_chan_str_len(int64_t h) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return 0;
    u_sync_lock_acquire(&ch->lock);
    int64_t n = (int64_t)ch->count;
    u_sync_lock_release(&ch->lock);
    return n;
}
static inline U_MAYBE_UNUSED void u_sync_chan_str_destroy(int64_t h) {
    u_sync_chan_str_t* ch = (u_sync_chan_str_t*)u_sync_handle_to_ptr(h);
    if (!ch) return;
    for (size_t i = 0; i < ch->count; i++) {
        size_t idx = (ch->head + i) % ch->cap;
        u_string_drop(&ch->buf[idx]);
    }
    u_sync_cond_destroy(&ch->not_empty);
    u_sync_cond_destroy(&ch->not_full);
    u_sync_lock_destroy(&ch->lock);
    u_dealloc(ch->buf);
    u_dealloc(ch);
}

"#,
            );
        }
        if self.uses_gui {
            self.out
                .push_str("#ifndef U_GUI_H\n#include \"u_gui.h\"\n#endif\n\n");
        } else if self.uses_gui_state {
            self.out.push_str(
                r#"/* No-op GUI reactive state stubs when compiling without a ui block */
static inline U_MAYBE_UNUSED const char* u_gui_active_get_state(int32_t slot) {
    (void)slot;
    return "";
}
static inline U_MAYBE_UNUSED void u_gui_active_set_state(int32_t slot, const char* text) {
    (void)slot;
    (void)text;
}
static inline U_MAYBE_UNUSED const char* u_gui_active_get_textfield(int32_t id) {
    (void)id;
    return "";
}
static inline U_MAYBE_UNUSED void u_gui_active_set_textfield(int32_t id, const char* text) {
    (void)id;
    (void)text;
}
static inline U_MAYBE_UNUSED void u_gui_active_set_textfield_readonly(int32_t id, int32_t readonly) {
    (void)id;
    (void)readonly;
}
static inline U_MAYBE_UNUSED void u_gui_active_set_on_change(void (*cb)(void)) {
    (void)cb;
}

"#,
            );
        }
        if self.uses_async || self.uses_actors {
            if self.uses_actors {
                self.out.push_str("#define U_HAS_ACTORS 1\n");
                self.out.push_str("static U_MAYBE_UNUSED void u_actor_drain_and_shutdown(void);\n");
            }
            self.out.push_str(
                r#"/* Portable bounded cooperative thread-pool executor for U-Lang async/await & Actors */
#define U_ASYNC_POOL_WORKERS 4
#define U_ASYNC_QUEUE_CAP 4096
typedef void (*u_async_task_fn_t)(void*);
typedef struct {
    u_async_task_fn_t fn;
    void* arg;
} u_async_task_t;

typedef struct {
    volatile bool done;
    u_async_task_fn_t waiter_fn;
    void* waiter_arg;
} u_future_hdr_t;

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
typedef struct {
    CRITICAL_SECTION lock;
    CONDITION_VARIABLE work_cv;
    CONDITION_VARIABLE done_cv;
    HANDLE workers[U_ASYNC_POOL_WORKERS];
    u_async_task_t queue[U_ASYNC_QUEUE_CAP];
    size_t head;
    size_t tail;
    size_t count;
    bool shutdown;
    bool initialized;
} u_async_pool_t;
static u_async_pool_t u__async_pool;
static INIT_ONCE u__async_once = INIT_ONCE_STATIC_INIT;

static inline U_MAYBE_UNUSED void u_async_lock(void) { EnterCriticalSection(&u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_unlock(void) { LeaveCriticalSection(&u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_wait_work(void) { SleepConditionVariableCS(&u__async_pool.work_cv, &u__async_pool.lock, INFINITE); }
static inline U_MAYBE_UNUSED void u_async_signal_work(void) { WakeConditionVariable(&u__async_pool.work_cv); }
static inline U_MAYBE_UNUSED void u_async_broadcast_work(void) { WakeAllConditionVariable(&u__async_pool.work_cv); }
static inline U_MAYBE_UNUSED void u_async_wait_done(void) { SleepConditionVariableCS(&u__async_pool.done_cv, &u__async_pool.lock, INFINITE); }
static inline U_MAYBE_UNUSED void u_async_broadcast_done(void) { WakeAllConditionVariable(&u__async_pool.done_cv); }
typedef ULONGLONG u_async_deadline_t;
static inline U_MAYBE_UNUSED u_async_deadline_t u_async_deadline_init(uint64_t timeout_ms) {
    ULONGLONG now = GetTickCount64();
    if ((ULONGLONG)timeout_ms > ((ULONGLONG)UINT64_MAX - now)) {
        return (ULONGLONG)UINT64_MAX;
    }
    return now + (ULONGLONG)timeout_ms;
}
static inline U_MAYBE_UNUSED bool u_async_deadline_expired(u_async_deadline_t dl) {
    return GetTickCount64() >= dl;
}
static inline U_MAYBE_UNUSED bool u_async_timedwait_done(u_async_deadline_t dl) {
    ULONGLONG now = GetTickCount64();
    if (now >= dl) return false;
    ULONGLONG diff = dl - now;
    DWORD ms = (diff > (ULONGLONG)0xFFFFFFFEUL) ? (DWORD)0xFFFFFFFEUL : (DWORD)diff;
    if (!SleepConditionVariableCS(&u__async_pool.done_cv, &u__async_pool.lock, ms)) {
        if (GetLastError() == ERROR_TIMEOUT) return false;
    }
    return true;
}

static U_MAYBE_UNUSED DWORD WINAPI u_async_worker_main(LPVOID unused) {
    (void)unused;
    for (;;) {
        u_async_task_t task;
        u_async_lock();
        while (u__async_pool.count == 0 && !u__async_pool.shutdown) {
            u_async_wait_work();
        }
        if (u__async_pool.count == 0 && u__async_pool.shutdown) {
            u_async_unlock();
            break;
        }
        task = u__async_pool.queue[u__async_pool.head];
        u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
        u__async_pool.count--;
        u_async_unlock();
        task.fn(task.arg);
    }
    return 0;
}

static U_MAYBE_UNUSED void u_async_pool_shutdown(void) {
    if (!u__async_pool.initialized) return;
#ifdef U_HAS_ACTORS
    u_actor_drain_and_shutdown();
#endif
    u_async_lock();
    u__async_pool.shutdown = true;
    u_async_broadcast_work();
    u_async_unlock();
    for (int i = 0; i < U_ASYNC_POOL_WORKERS; i++) {
        if (u__async_pool.workers[i]) {
            WaitForSingleObject(u__async_pool.workers[i], INFINITE);
            CloseHandle(u__async_pool.workers[i]);
            u__async_pool.workers[i] = NULL;
        }
    }
    DeleteCriticalSection(&u__async_pool.lock);
    u__async_pool.initialized = false;
}

static U_MAYBE_UNUSED BOOL CALLBACK u_async_init_once_cb(PINIT_ONCE once, PVOID param, PVOID* ctx) {
    (void)once; (void)param; (void)ctx;
    memset(&u__async_pool, 0, sizeof(u__async_pool));
    InitializeCriticalSection(&u__async_pool.lock);
    InitializeConditionVariable(&u__async_pool.work_cv);
    InitializeConditionVariable(&u__async_pool.done_cv);
    for (int i = 0; i < U_ASYNC_POOL_WORKERS; i++) {
        HANDLE h = CreateThread(NULL, 0, u_async_worker_main, NULL, 0, NULL);
        if (!h) { fprintf(stderr, "u async runtime: CreateThread failed\n"); abort(); }
        u__async_pool.workers[i] = h;
    }
    u__async_pool.initialized = true;
    atexit(u_async_pool_shutdown);
    return TRUE;
}

static inline U_MAYBE_UNUSED void u_async_pool_ensure_init(void) {
    InitOnceExecuteOnce(&u__async_once, u_async_init_once_cb, NULL, NULL);
}
#elif defined(__wasi__)
/* Single-threaded cooperative queue executor for WASI (no pthread worker pool) */
typedef struct {
    u_async_task_t queue[U_ASYNC_QUEUE_CAP];
    size_t head;
    size_t tail;
    size_t count;
    bool shutdown;
    bool initialized;
} u_async_pool_t;
static u_async_pool_t u__async_pool;

static inline U_MAYBE_UNUSED void u_async_lock(void) {}
static inline U_MAYBE_UNUSED void u_async_unlock(void) {}
static inline U_MAYBE_UNUSED void u_async_wait_work(void) {}
static inline U_MAYBE_UNUSED void u_async_signal_work(void) {}
static inline U_MAYBE_UNUSED void u_async_broadcast_work(void) {}
static inline U_MAYBE_UNUSED void u_async_wait_done(void) {}
static inline U_MAYBE_UNUSED void u_async_broadcast_done(void) {}
typedef uint64_t u_async_deadline_t;
static inline U_MAYBE_UNUSED u_async_deadline_t u_async_deadline_init(uint64_t timeout_ms) {
    (void)timeout_ms;
    return 0;
}
static inline U_MAYBE_UNUSED bool u_async_deadline_expired(u_async_deadline_t dl) {
    (void)dl;
    return true;
}
static inline U_MAYBE_UNUSED bool u_async_timedwait_done(u_async_deadline_t dl) {
    (void)dl;
    return false;
}

static U_MAYBE_UNUSED void u_async_pool_shutdown(void) {
    if (!u__async_pool.initialized) return;
#ifdef U_HAS_ACTORS
    u_actor_drain_and_shutdown();
#endif
    while (u__async_pool.count > 0) {
        u_async_task_t task = u__async_pool.queue[u__async_pool.head];
        u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
        u__async_pool.count--;
        task.fn(task.arg);
    }
    u__async_pool.shutdown = true;
    u__async_pool.initialized = false;
}

static inline U_MAYBE_UNUSED void u_async_pool_ensure_init(void) {
    if (u__async_pool.initialized) return;
    memset(&u__async_pool, 0, sizeof(u__async_pool));
    u__async_pool.initialized = true;
    atexit(u_async_pool_shutdown);
}
#else
#include <pthread.h>
#include <time.h>
typedef struct {
    pthread_mutex_t lock;
    pthread_cond_t work_cv;
    pthread_cond_t done_cv;
    pthread_t workers[U_ASYNC_POOL_WORKERS];
    u_async_task_t queue[U_ASYNC_QUEUE_CAP];
    size_t head;
    size_t tail;
    size_t count;
    bool shutdown;
    bool initialized;
} u_async_pool_t;
static u_async_pool_t u__async_pool;
static pthread_once_t u__async_once = PTHREAD_ONCE_INIT;

static inline U_MAYBE_UNUSED void u_async_lock(void) { pthread_mutex_lock(&u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_unlock(void) { pthread_mutex_unlock(&u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_wait_work(void) { pthread_cond_wait(&u__async_pool.work_cv, &u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_signal_work(void) { pthread_cond_signal(&u__async_pool.work_cv); }
static inline U_MAYBE_UNUSED void u_async_broadcast_work(void) { pthread_cond_broadcast(&u__async_pool.work_cv); }
static inline U_MAYBE_UNUSED void u_async_wait_done(void) { pthread_cond_wait(&u__async_pool.done_cv, &u__async_pool.lock); }
static inline U_MAYBE_UNUSED void u_async_broadcast_done(void) { pthread_cond_broadcast(&u__async_pool.done_cv); }
typedef struct timespec u_async_deadline_t;
static inline U_MAYBE_UNUSED u_async_deadline_t u_async_deadline_init(uint64_t timeout_ms) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += (time_t)(timeout_ms / 1000ULL);
    ts.tv_nsec += (long)((timeout_ms % 1000ULL) * 1000000ULL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    return ts;
}
static inline U_MAYBE_UNUSED bool u_async_deadline_expired(u_async_deadline_t dl) {
    struct timespec now;
    clock_gettime(CLOCK_REALTIME, &now);
    if (now.tv_sec != dl.tv_sec) return now.tv_sec > dl.tv_sec;
    return now.tv_nsec >= dl.tv_nsec;
}
static inline U_MAYBE_UNUSED bool u_async_timedwait_done(u_async_deadline_t dl) {
    int rc = pthread_cond_timedwait(&u__async_pool.done_cv, &u__async_pool.lock, &dl);
    return rc != ETIMEDOUT;
}

static U_MAYBE_UNUSED void* u_async_worker_main(void* unused) {
    (void)unused;
    for (;;) {
        u_async_task_t task;
        u_async_lock();
        while (u__async_pool.count == 0 && !u__async_pool.shutdown) {
            u_async_wait_work();
        }
        if (u__async_pool.count == 0 && u__async_pool.shutdown) {
            u_async_unlock();
            break;
        }
        task = u__async_pool.queue[u__async_pool.head];
        u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
        u__async_pool.count--;
        u_async_unlock();
        task.fn(task.arg);
    }
    return NULL;
}

static U_MAYBE_UNUSED void u_async_pool_shutdown(void) {
    if (!u__async_pool.initialized) return;
#ifdef U_HAS_ACTORS
    u_actor_drain_and_shutdown();
#endif
    u_async_lock();
    u__async_pool.shutdown = true;
    u_async_broadcast_work();
    u_async_unlock();
    for (int i = 0; i < U_ASYNC_POOL_WORKERS; i++) {
        pthread_join(u__async_pool.workers[i], NULL);
    }
    pthread_cond_destroy(&u__async_pool.done_cv);
    pthread_cond_destroy(&u__async_pool.work_cv);
    pthread_mutex_destroy(&u__async_pool.lock);
    u__async_pool.initialized = false;
}

static U_MAYBE_UNUSED void u_async_init_once_cb(void) {
    memset(&u__async_pool, 0, sizeof(u__async_pool));
    pthread_mutex_init(&u__async_pool.lock, NULL);
    pthread_cond_init(&u__async_pool.work_cv, NULL);
    pthread_cond_init(&u__async_pool.done_cv, NULL);
    for (int i = 0; i < U_ASYNC_POOL_WORKERS; i++) {
        if (pthread_create(&u__async_pool.workers[i], NULL, u_async_worker_main, NULL) != 0) {
            fprintf(stderr, "u async runtime: pthread_create failed\n");
            abort();
        }
    }
    u__async_pool.initialized = true;
    atexit(u_async_pool_shutdown);
}

static inline U_MAYBE_UNUSED void u_async_pool_ensure_init(void) {
    pthread_once(&u__async_once, u_async_init_once_cb);
}
#endif

static inline U_MAYBE_UNUSED void u_async_pool_submit(u_async_task_fn_t fn, void* arg) {
    u_async_pool_ensure_init();
    u_async_lock();
    if (u__async_pool.count < U_ASYNC_QUEUE_CAP) {
        u__async_pool.queue[u__async_pool.tail].fn = fn;
        u__async_pool.queue[u__async_pool.tail].arg = arg;
        u__async_pool.tail = (u__async_pool.tail + 1) % U_ASYNC_QUEUE_CAP;
        u__async_pool.count++;
        u_async_signal_work();
        u_async_unlock();
    } else {
        u_async_unlock();
        fn(arg);
    }
}

static inline U_MAYBE_UNUSED void u_async_complete_hdr(u_future_hdr_t* h) {
    u_async_lock();
    h->done = true;
    u_async_task_fn_t fn = h->waiter_fn;
    void* arg = h->waiter_arg;
    h->waiter_fn = NULL;
    h->waiter_arg = NULL;
    u_async_broadcast_done();
    u_async_unlock();
    if (fn) {
        u_async_pool_submit(fn, arg);
    }
}

static inline U_MAYBE_UNUSED bool u_async_try_suspend(u_future_hdr_t* child, u_async_task_fn_t resume_fn, void* frame) {
    u_async_pool_ensure_init();
    u_async_lock();
    if (child->done) {
        u_async_unlock();
        return false;
    }
    child->waiter_fn = resume_fn;
    child->waiter_arg = frame;
    u_async_unlock();
    return true;
}

static inline U_MAYBE_UNUSED void u_async_await_flag(volatile bool* done_flag) {
    u_async_pool_ensure_init();
    u_async_lock();
    while (!(*done_flag)) {
        if (u__async_pool.count > 0) {
            u_async_task_t task = u__async_pool.queue[u__async_pool.head];
            u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
            u__async_pool.count--;
            u_async_unlock();
            task.fn(task.arg);
            u_async_lock();
        } else {
            u_async_wait_done();
        }
    }
    u_async_unlock();
}

"#,
            );
            if self.uses_actors {
                self.out.push_str(
                    r#"/* Thread-safe FIFO Actor Mailboxes & Actor Registry on the Shared Worker Pool */
#ifndef U_ACTOR_MBOX_CAPACITY
#define U_ACTOR_MBOX_CAPACITY 1024u
#endif
/* Hard backpressure cap for fire-and-forget enqueueing. Soft cap U_ACTOR_MBOX_CAPACITY
 * remains the threshold checked by actor_send_timeout / actor_call_timeout so callers
 * can observe mailbox-full timeouts cleanly before hitting blocking backpressure. */
#ifndef U_ACTOR_MBOX_HARD_CAPACITY
#define U_ACTOR_MBOX_HARD_CAPACITY (U_ACTOR_MBOX_CAPACITY * 2u)
#endif

typedef struct u_actor_msg {
    void (*dispatch)(void* actor, void* msg);
    void* actor;
    struct u_actor_msg* next;
    bool has_reply;
    volatile bool done;
    bool timed_out;
} u_actor_msg_t;

/* Note: c.rs intentionally emits an inline, self-contained actor runtime so
 * generated programs compile as standalone single-file C99 output without
 * external link dependencies. The standalone embeddable C runtime library
 * lives separately in runtime/actor_runtime.{h,c}. */
typedef struct {
    u_actor_msg_t* head;
    u_actor_msg_t* tail;
    size_t count;
    size_t full_waiters;
    bool scheduled;
    int cancelled;
    int terminated;
} u_actor_mbox_t;

typedef struct u_actor_frame {
    const u_actor_mbox_t* mbox;
    struct u_actor_frame* prev;
} u_actor_frame_t;

static U_THREAD_LOCAL u_actor_frame_t* u__tls_actor_stack = NULL;

static inline U_MAYBE_UNUSED bool u_actor_is_on_current_thread(const u_actor_mbox_t* target) {
    for (u_actor_frame_t* cur = u__tls_actor_stack; cur != NULL; cur = cur->prev) {
        if (cur->mbox == target) {
            return true;
        }
    }
    return false;
}

typedef struct u_actor_reg_node {
    void* actor;
    void (*drop_fn)(void* actor);
    struct u_actor_reg_node* next;
} u_actor_reg_node_t;

static u_actor_reg_node_t* u__actor_reg_head = NULL;

static U_MAYBE_UNUSED void u_actor_noop_dispatch(void* actor, void* msg) {
    (void)actor;
    (void)msg;
}

static U_MAYBE_UNUSED void u_actor_mbox_pump(void* raw_mbox) {
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)raw_mbox;
    for (;;) {
        u_async_lock();
        u_actor_msg_t* msg = mbox->head;
        if (!msg) {
            mbox->scheduled = false;
            u_async_broadcast_done();
            u_async_unlock();
            return;
        }
        mbox->head = msg->next;
        if (!mbox->head) {
            mbox->tail = NULL;
        }
        if (mbox->count > 0) {
            mbox->count--;
        }
        if (mbox->full_waiters > 0) {
            u_async_broadcast_done();
        }
        msg->next = NULL;
        u_async_unlock();

        bool has_reply = msg->has_reply;
        u_actor_frame_t frame;
        frame.mbox = mbox;
        frame.prev = u__tls_actor_stack;
        u__tls_actor_stack = &frame;
        msg->dispatch(msg->actor, msg);
        u__tls_actor_stack = frame.prev;

        if (has_reply) {
            u_async_lock();
            bool abandoned = msg->timed_out;
            msg->done = true;
            u_async_broadcast_done();
            u_async_unlock();
            if (abandoned) {
                u_dealloc(msg);
            }
        } else {
            u_dealloc(msg);
        }
    }
}

static inline U_MAYBE_UNUSED void u_actor_enqueue_mbox(u_actor_mbox_t* mbox, u_actor_msg_t* msg) {
    u_async_pool_ensure_init();
    bool need_schedule = false;
    u_async_lock();
#if !defined(__wasi__)
    /* Apply bounded backpressure with cooperative pool draining on other threads;
     * never block an actor posting to itself to avoid self-deadlock. */
    while (mbox->count >= U_ACTOR_MBOX_HARD_CAPACITY && !mbox->cancelled && !mbox->terminated &&
           !u_actor_is_on_current_thread(mbox)) {
        if (u__async_pool.count > 0) {
            u_async_task_t task = u__async_pool.queue[u__async_pool.head];
            u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
            u__async_pool.count--;
            u_async_unlock();
            task.fn(task.arg);
            u_async_lock();
        } else {
            mbox->full_waiters++;
            u_async_wait_done();
            mbox->full_waiters--;
        }
    }
#endif
    msg->next = NULL;
    if (mbox->tail) {
        mbox->tail->next = msg;
        mbox->tail = msg;
    } else {
        mbox->head = msg;
        mbox->tail = msg;
    }
    mbox->count++;
    if (!mbox->scheduled) {
        mbox->scheduled = true;
        need_schedule = true;
    }
    u_async_unlock();
    if (need_schedule) {
        u_async_pool_submit(u_actor_mbox_pump, mbox);
    }
}

static inline U_MAYBE_UNUSED void u_actor_post(u_actor_mbox_t* mbox, u_actor_msg_t* msg) {
    msg->has_reply = false;
    msg->done = false;
    msg->timed_out = false;
    u_actor_enqueue_mbox(mbox, msg);
}

static inline U_MAYBE_UNUSED bool u_actor_call(u_actor_mbox_t* mbox, u_actor_msg_t* msg) {
    if (u_actor_is_on_current_thread(mbox)) {
        fprintf(stderr, "u actor runtime: re-entrant actor call cycle detected; aborting call\n");
        msg->has_reply = true;
        msg->done = true;
        msg->timed_out = false;
        return false;
    }
    msg->has_reply = true;
    msg->done = false;
    msg->timed_out = false;
    u_actor_enqueue_mbox(mbox, msg);
    u_async_await_flag(&msg->done);
    return true;
}

static inline U_MAYBE_UNUSED bool u_actor_send_timeout_ms(void* actor, int64_t timeout_ms) {
    if (!actor || timeout_ms < 0) return false;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_deadline_t dl = u_async_deadline_init((uint64_t)timeout_ms);
    u_async_lock();
    for (;;) {
        if (mbox->cancelled || mbox->terminated) {
            u_async_unlock();
            return false;
        }
        if (mbox->count < U_ACTOR_MBOX_CAPACITY) {
            u_async_unlock();
            return true;
        }
        if (timeout_ms == 0 || u_async_deadline_expired(dl)) {
            u_async_unlock();
            return false;
        }
        mbox->full_waiters++;
        (void)u_async_timedwait_done(dl);
        mbox->full_waiters--;
    }
}

static inline U_MAYBE_UNUSED bool u_actor_call_timeout_ms(void* actor, int64_t timeout_ms) {
    if (!actor || timeout_ms < 0) return false;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_deadline_t dl = u_async_deadline_init((uint64_t)timeout_ms);
    u_actor_msg_t* msg = (u_actor_msg_t*)u_alloc(sizeof(u_actor_msg_t));
    memset(msg, 0, sizeof(*msg));
    msg->dispatch = u_actor_noop_dispatch;
    msg->actor = actor;
    msg->has_reply = true;
    msg->done = false;
    msg->timed_out = false;

    u_async_lock();
    for (;;) {
        if (mbox->cancelled || mbox->terminated || u_actor_is_on_current_thread(mbox)) {
            u_async_unlock();
            u_dealloc(msg);
            return false;
        }
        if (mbox->count < U_ACTOR_MBOX_CAPACITY) {
            break;
        }
        if (timeout_ms == 0 || u_async_deadline_expired(dl)) {
            u_async_unlock();
            u_dealloc(msg);
            return false;
        }
        mbox->full_waiters++;
        (void)u_async_timedwait_done(dl);
        mbox->full_waiters--;
    }

    bool need_schedule = false;
    msg->next = NULL;
    if (mbox->tail) {
        mbox->tail->next = msg;
        mbox->tail = msg;
    } else {
        mbox->head = msg;
        mbox->tail = msg;
    }
    mbox->count++;
    if (!mbox->scheduled) {
        mbox->scheduled = true;
        need_schedule = true;
    }
    u_async_unlock();
    if (need_schedule) {
        u_async_pool_submit(u_actor_mbox_pump, mbox);
    }

    u_async_lock();
    while (!msg->done) {
        if (mbox->cancelled || mbox->terminated || timeout_ms == 0 || u_async_deadline_expired(dl)) {
            msg->timed_out = true;
            u_async_unlock();
            return false;
        }
        (void)u_async_timedwait_done(dl);
    }
    u_async_unlock();
    u_dealloc(msg);
    return true;
}

static inline U_MAYBE_UNUSED void u_actor_cancel(void* actor) {
    if (!actor) return;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_lock();
    mbox->cancelled = 1;
    u_async_broadcast_done();
    u_async_unlock();
}

static inline U_MAYBE_UNUSED bool u_actor_is_cancelled(void* actor) {
    if (!actor) return false;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_lock();
    bool cancelled = (mbox->cancelled != 0);
    u_async_unlock();
    return cancelled;
}

static inline U_MAYBE_UNUSED void u_actor_terminate(void* actor) {
    if (!actor) return;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_lock();
    mbox->cancelled = 1;
    mbox->terminated = 1;
    u_async_broadcast_done();
    u_async_unlock();
}

static inline U_MAYBE_UNUSED bool u_actor_is_terminated(void* actor) {
    if (!actor) return false;
    u_async_pool_ensure_init();
    u_actor_mbox_t* mbox = (u_actor_mbox_t*)actor;
    u_async_lock();
    bool terminated = (mbox->terminated != 0);
    u_async_unlock();
    return terminated;
}

static inline U_MAYBE_UNUSED void u_actor_registry_register(void* actor, void (*drop_fn)(void* actor)) {
    u_async_pool_ensure_init();
    u_actor_reg_node_t* node = (u_actor_reg_node_t*)u_alloc(sizeof(u_actor_reg_node_t));
    node->actor = actor;
    node->drop_fn = drop_fn;
    u_async_lock();
    node->next = u__actor_reg_head;
    u__actor_reg_head = node;
    u_async_unlock();
}

static U_MAYBE_UNUSED void u_actor_drain_and_shutdown(void) {
    if (!u__async_pool.initialized) return;
    u_async_lock();
    for (;;) {
        bool busy = (u__async_pool.count > 0);
        if (!busy) {
            for (u_actor_reg_node_t* n = u__actor_reg_head; n != NULL; n = n->next) {
                u_actor_mbox_t* mbox = (u_actor_mbox_t*)n->actor;
                if (mbox->scheduled || mbox->head != NULL) {
                    busy = true;
                    break;
                }
            }
        }
        if (!busy) {
            break;
        }
        if (u__async_pool.count > 0) {
            u_async_task_t task = u__async_pool.queue[u__async_pool.head];
            u__async_pool.head = (u__async_pool.head + 1) % U_ASYNC_QUEUE_CAP;
            u__async_pool.count--;
            u_async_unlock();
            task.fn(task.arg);
            u_async_lock();
        } else {
            u_async_wait_done();
        }
    }
    u_actor_reg_node_t* list = u__actor_reg_head;
    u__actor_reg_head = NULL;
    u_async_unlock();

    while (list) {
        u_actor_reg_node_t* next = list->next;
        if (list->drop_fn) {
            list->drop_fn(list->actor);
        }
        u_dealloc(list->actor);
        u_dealloc(list);
        list = next;
    }
}

"#,
                );
            }
        }
    }

    // ==================== Declarations ====================

    fn emit_const_decls(&mut self, program: &Program) {
        let mut folded: HashMap<String, ConstVal> = HashMap::new();
        for decl in &program.declarations {
            if let Declaration::Const(c) = decl {
                let init = if let Some(val) = eval_const_expr(&c.value, &folded) {
                    let lit = val.to_c_literal(&c.ty);
                    folded.insert(c.name.clone(), val);
                    lit
                } else {
                    self.emit_expr(&c.value)
                };
                let cname = c_ident(&c.name);
                let decl_str = match c.ty {
                    Type::Str => format!("static U_MAYBE_UNUSED const char* const {} = {};", cname, init),
                    _ => format!("static U_MAYBE_UNUSED const {} {} = {};", self.type_to_c(&c.ty), cname, init),
                };
                self.emit_line(&decl_str);
            }
        }
    }

    fn emit_extern_decls(&mut self, program: &Program) {
        const STD_LIBC: &[&str] = &[
            "printf", "fprintf", "sprintf", "snprintf", "puts", "putchar", "malloc", "calloc",
            "realloc", "free", "strlen", "strcmp", "strncmp", "strcpy", "memcpy", "memmove",
            "memset", "exit", "abort",
        ];
        for decl in &program.declarations {
            if let Declaration::ExternBlock(eb) = decl {
                for ef in &eb.functions {
                    if STD_LIBC.contains(&ef.name.as_str()) {
                        continue; // already declared cleanly by standard headers
                    }
                    let ret = self.type_to_c(&ef.return_type);
                    let mut params: Vec<String> = ef
                        .params
                        .iter()
                        .map(|p| self.param_to_c(&p.name, &p.ty))
                        .collect();
                    if ef.is_variadic {
                        params.push("...".to_string());
                    }
                    let param_str = if params.is_empty() {
                        "void".to_string()
                    } else {
                        params.join(", ")
                    };
                    self.emit_line(&format!("extern {} {}({});", ret, ef.name, param_str));
                }
            }
        }
    }

    fn emit_struct_forward_decls(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    self.emit_line(&format!("typedef struct u_type_{0} u_type_{0};", s.name));
                }
                Declaration::Enum(e) => {
                    self.emit_line(&format!("typedef struct u_type_{0} u_type_{0};", e.name));
                }
                _ => {}
            }
        }
    }

    fn emit_collection_typedefs(&mut self) {
        // Forward-declare all collection and function-value structs so mutually referencing
        // signatures like `Vec<fn(i32) -> i32>` and `fn(Vec<i32>) -> i32` always compile in C99.
        let tuple_types = self.tuple_types.clone();
        for elems in &tuple_types {
            let m = mangle_type(&Type::Tuple(elems.clone()));
            self.emit_line(&format!("typedef struct u_tup_{0} u_tup_{0};", m));
        }
        let future_types = self.future_types.clone();
        for inner in &future_types {
            let m = mangle_type(inner);
            self.emit_line(&format!("typedef struct u_future_{0} u_future_{0};", m));
        }
        let vec_types = self.vec_types.clone();
        for elem in &vec_types {
            let m = mangle_type(elem);
            self.emit_line(&format!("typedef struct u_vec_{0} u_vec_{0};", m));
        }
        let map_types = self.map_types.clone();
        for (k, v) in &map_types {
            let mk = mangle_type(k);
            let mv = mangle_type(v);
            self.emit_line(&format!("typedef struct u_hm_{0}_{1} u_hm_{0}_{1};", mk, mv));
        }
        let fn_types = self.fn_types.clone();
        for (params, ret) in &fn_types {
            let fty = Type::Function {
                params: params.clone(),
                ret: Box::new(ret.clone()),
            };
            let m = mangle_type(&fty);
            self.emit_line(&format!("typedef struct u_fn_{0} u_fn_{0};", m));
        }
        // Complete fat-closure struct definitions before Vec/HashMap/user structs
        for (params, ret) in &fn_types {
            let fty = Type::Function {
                params: params.clone(),
                ret: Box::new(ret.clone()),
            };
            let m = mangle_type(&fty);
            let ret_c = self.type_to_c(ret);
            let mut c_params = vec!["const void* __env".to_string()];
            for p in params {
                c_params.push(self.type_to_c(p));
            }
            self.emit_line(&format!(
                "struct u_fn_{} {{ {} (*call)({}); uint64_t env[(U_CLOSURE_ENV_BYTES + 7u) / 8u]; }};",
                m,
                ret_c,
                c_params.join(", ")
            ));
        }
        for elem in &vec_types {
            let m = mangle_type(elem);
            let cty = self.type_to_c(elem);
            self.emit_line(&format!(
                "struct u_vec_{} {{ {}* data; size_t len; size_t cap; }};",
                m, cty
            ));
        }
        for (k, v) in &map_types {
            let mk = mangle_type(k);
            let mv = mangle_type(v);
            let ck = self.type_to_c(k);
            let cv = self.type_to_c(v);
            self.emit_line(&format!(
                "typedef struct {{ {} key; {} val; uint8_t state; }} u_hm_slot_{}_{};",
                ck, cv, mk, mv
            ));
            self.emit_line(&format!(
                "struct u_hm_{0}_{1} {{ u_hm_slot_{0}_{1}* slots; size_t len; size_t tombs; size_t cap; }};",
                mk, mv
            ));
        }
        if !self.vec_types.is_empty()
            || !self.map_types.is_empty()
            || !self.future_types.is_empty()
            || !self.fn_types.is_empty()
            || !self.tuple_types.is_empty()
        {
            self.out.push('\n');
        }
    }

    fn emit_struct_bodies(&mut self, program: &Program) {
        // Emit structs, enums, and tuples in topological dependency order so by-value nested types are always complete in C99.
        enum BodyItem<'a> {
            Struct(&'a StructDecl),
            Enum(&'a EnumDecl),
            Tuple(Vec<Type>),
        }

        fn collect_by_value_body_deps(ty: &Type, out: &mut Vec<String>) {
            match ty {
                Type::Named(n) => out.push(format!("n:{}", n)),
                Type::Tuple(_) => out.push(format!("t:{}", mangle_type(ty))),
                Type::Vec(inner) => collect_by_value_body_deps(inner, out),
                Type::HashMap(k, v) => {
                    collect_by_value_body_deps(k, out);
                    collect_by_value_body_deps(v, out);
                }
                Type::Box(_) | Type::Ref { .. } => {}
                _ => {}
            }
        }

        let mut type_decls: std::collections::HashMap<String, BodyItem> =
            std::collections::HashMap::new();
        let mut decl_order: Vec<String> = Vec::new();
        for elems in &self.tuple_types {
            let key = format!("t:{}", mangle_type(&Type::Tuple(elems.clone())));
            type_decls.insert(key.clone(), BodyItem::Tuple(elems.clone()));
            decl_order.push(key);
        }
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    let key = format!("n:{}", s.name);
                    type_decls.insert(key.clone(), BodyItem::Struct(s));
                    decl_order.push(key);
                }
                Declaration::Enum(e) => {
                    let key = format!("n:{}", e.name);
                    type_decls.insert(key.clone(), BodyItem::Enum(e));
                    decl_order.push(key);
                }
                _ => {}
            }
        }

        let mut emitted: HashSet<String> = HashSet::new();
        let mut visiting: HashSet<String> = HashSet::new();
        let mut sorted: Vec<String> = Vec::new();

        fn visit_type_deps(
            key: &str,
            type_decls: &std::collections::HashMap<String, BodyItem>,
            emitted: &mut HashSet<String>,
            visiting: &mut HashSet<String>,
            sorted: &mut Vec<String>,
        ) {
            if emitted.contains(key) || !visiting.insert(key.to_string()) {
                return;
            }
            if let Some(item) = type_decls.get(key) {
                let mut deps = Vec::new();
                match item {
                    BodyItem::Struct(s) => {
                        for f in &s.fields {
                            collect_by_value_body_deps(&f.ty, &mut deps);
                        }
                    }
                    BodyItem::Enum(e) => {
                        for v in &e.variants {
                            if let Some(pty) = &v.payload {
                                collect_by_value_body_deps(pty, &mut deps);
                            }
                        }
                    }
                    BodyItem::Tuple(elems) => {
                        for elem in elems {
                            collect_by_value_body_deps(elem, &mut deps);
                        }
                    }
                }
                for dep in deps {
                    visit_type_deps(&dep, type_decls, emitted, visiting, sorted);
                }
            }
            visiting.remove(key);
            emitted.insert(key.to_string());
            sorted.push(key.to_string());
        }

        for key in decl_order {
            visit_type_deps(&key, &type_decls, &mut emitted, &mut visiting, &mut sorted);
        }

        for key in sorted {
            if let Some(item) = type_decls.get(&key) {
                match item {
                    BodyItem::Struct(s) => {
                        if s.is_repr_c {
                            self.emit_line("/* #[repr(C)] */");
                        }
                        self.emit_line(&format!("struct u_type_{} {{", s.name));
                        self.indent += 1;
                        if s.fields.is_empty() {
                            self.emit_line("uint8_t _empty;");
                        } else {
                            for f in &s.fields {
                                self.emit_line(&format!(
                                    "{};",
                                    self.param_to_c(&c_ident(&f.name), &f.ty)
                                ));
                            }
                        }
                        self.indent -= 1;
                        self.emit_line("};");
                        self.out.push('\n');
                    }
                    BodyItem::Enum(e) => {
                        if e.is_repr_c {
                            self.emit_line("/* #[repr(C)] */");
                            if e.variants.iter().any(|v| v.payload.is_some()) {
                                self.emit_line(
                                    "/* C99 layout: int32_t tag followed by payload union */",
                                );
                            } else {
                                self.emit_line("/* C99 layout: int32_t tag */");
                            }
                        }
                        self.emit_line(&format!("struct u_type_{} {{", e.name));
                        self.indent += 1;
                        self.emit_line("int32_t tag;");
                        let has_payload = e.variants.iter().any(|v| v.payload.is_some());
                        if has_payload {
                            self.emit_line("union {");
                            self.indent += 1;
                            for (tag, v) in e.variants.iter().enumerate() {
                                if let Some(pty) = &v.payload {
                                    self.emit_line(&format!(
                                        "{};",
                                        self.param_to_c(&format!("v{}", tag), pty)
                                    ));
                                }
                            }
                            self.indent -= 1;
                            self.emit_line("} data;");
                        }
                        self.indent -= 1;
                        self.emit_line("};");
                        self.out.push('\n');
                    }
                    BodyItem::Tuple(elems) => {
                        let m = mangle_type(&Type::Tuple(elems.clone()));
                        self.emit_line(&format!("struct u_tup_{} {{", m));
                        self.indent += 1;
                        if elems.is_empty() {
                            self.emit_line("char _empty;");
                        } else {
                            for (i, elem) in elems.iter().enumerate() {
                                self.emit_line(&format!(
                                    "{};",
                                    self.param_to_c(&format!("f{}", i), elem)
                                ));
                            }
                        }
                        self.indent -= 1;
                        self.emit_line("};");
                        self.out.push('\n');
                    }
                }
            }
        }
    }

    fn collect_dyn_traits(&self) -> std::collections::BTreeSet<String> {
        fn visit(ty: &Type, out: &mut std::collections::BTreeSet<String>) {
            match ty {
                Type::DynTrait(name) => {
                    out.insert(name.clone());
                }
                Type::Ref { inner, .. }
                | Type::Box(inner)
                | Type::Vec(inner)
                | Type::Future(inner) => visit(inner, out),
                Type::HashMap(k, v) => {
                    visit(k, out);
                    visit(v, out);
                }
                Type::Function { params, ret } => {
                    for p in params {
                        visit(p, out);
                    }
                    visit(ret, out);
                }
                Type::Tuple(elems) => {
                    for e in elems {
                        visit(e, out);
                    }
                }
                Type::Generic { args, .. } => {
                    for a in args {
                        visit(a, out);
                    }
                }
                _ => {}
            }
        }
        let mut traits = std::collections::BTreeSet::new();
        for (_, trait_name, _) in self.type_info.dyn_coercions.values() {
            traits.insert(trait_name.clone());
        }
        for ty in self.type_info.expr_types.values() {
            visit(ty, &mut traits);
        }
        for ty in self.type_info.var_types.values() {
            visit(ty, &mut traits);
        }
        for s in self.type_info.structs.values() {
            for (_, ty) in &s.fields {
                visit(ty, &mut traits);
            }
        }
        for e in self.type_info.enums.values() {
            for v in &e.variants {
                if let Some(pty) = &v.payload {
                    visit(pty, &mut traits);
                }
            }
        }
        for f in self.type_info.functions.values() {
            for p in &f.params {
                visit(p, &mut traits);
            }
            visit(&f.return_type, &mut traits);
        }
        for m in self.type_info.methods.values() {
            for p in &m.params {
                visit(&p.ty, &mut traits);
            }
            visit(&m.return_type, &mut traits);
        }
        for cl in self.type_info.closure_info.values() {
            for p in &cl.params {
                visit(&p.ty, &mut traits);
            }
            visit(&cl.return_type, &mut traits);
            for (_, cty) in &cl.captures {
                visit(cty, &mut traits);
            }
        }
        traits
    }

    fn emit_dyn_trait_defs(&mut self, program: &Program) {
        let dyn_traits = self.collect_dyn_traits();
        if dyn_traits.is_empty() {
            return;
        }
        for trait_name in &dyn_traits {
            let Some(trait_decl) = program.declarations.iter().find_map(|d| match d {
                Declaration::Trait(t) if t.name == *trait_name => Some(t),
                _ => None,
            }) else {
                continue;
            };
            self.emit_line(&format!("typedef struct u_vtbl_{} {{", trait_name));
            self.indent += 1;
            let mut emitted_any = false;
            for m in &trait_decl.methods {
                if !m.params.iter().any(|p| p.is_self) {
                    continue;
                }
                emitted_any = true;
                let ret = self.type_to_c(&m.return_type);
                let mut params = vec!["void* self".to_string()];
                for p in &m.params {
                    if p.is_self {
                        continue;
                    }
                    params.push(self.param_to_c(&c_ident(&p.name), &p.ty));
                }
                self.emit_line(&format!(
                    "{} (*{})({});",
                    ret,
                    m.name,
                    params.join(", ")
                ));
            }
            if !emitted_any {
                self.emit_line("char _unused;");
            }
            self.indent -= 1;
            self.emit_line(&format!("}} u_vtbl_{};", trait_name));
            self.emit_line(&format!("typedef struct u_dyn_{} {{", trait_name));
            self.indent += 1;
            self.emit_line("void* data;");
            self.emit_line(&format!("const u_vtbl_{}* vtable;", trait_name));
            self.indent -= 1;
            self.emit_line(&format!("}} u_dyn_{};", trait_name));
        }
        self.out.push('\n');
    }

    fn emit_dyn_trait_vtables(&mut self, program: &Program) {
        let dyn_traits = self.collect_dyn_traits();
        if dyn_traits.is_empty() {
            return;
        }
        for decl in &program.declarations {
            let Declaration::Impl(imp) = decl else {
                continue;
            };
            let Some(ref trait_name) = imp.trait_name else {
                continue;
            };
            if !dyn_traits.contains(trait_name) {
                continue;
            }
            let Some(trait_decl) = program.declarations.iter().find_map(|d| match d {
                Declaration::Trait(t) if t.name == *trait_name => Some(t),
                _ => None,
            }) else {
                continue;
            };
            let concrete = &imp.target_type;
            let mut entries = Vec::new();
            for m in &trait_decl.methods {
                if !m.params.iter().any(|p| p.is_self) {
                    continue;
                }
                if !imp.methods.iter().any(|im| im.name == m.name) {
                    continue;
                }
                let ret = self.type_to_c(&m.return_type);
                let mut params = vec!["void* self".to_string()];
                let mut call_args = vec![format!("(u_type_{}*)self", concrete)];
                for p in &m.params {
                    if p.is_self {
                        continue;
                    }
                    let pname = c_ident(&p.name);
                    params.push(self.param_to_c(&pname, &p.ty));
                    call_args.push(pname);
                }
                let thunk_name = format!("u_vthunk_{}__{}__{}", trait_name, concrete, m.name);
                self.emit_line(&format!(
                    "U_MAYBE_UNUSED static {} {}({}) {{",
                    ret,
                    thunk_name,
                    params.join(", ")
                ));
                self.indent += 1;
                if matches!(m.return_type, Type::Void) {
                    self.emit_line(&format!(
                        "u_method_{}__{}({});",
                        concrete,
                        m.name,
                        call_args.join(", ")
                    ));
                } else {
                    self.emit_line(&format!(
                        "return u_method_{}__{}({});",
                        concrete,
                        m.name,
                        call_args.join(", ")
                    ));
                }
                self.indent -= 1;
                self.emit_line("}");
                entries.push(format!(".{} = {}", m.name, thunk_name));
            }
            self.emit_line(&format!(
                "U_MAYBE_UNUSED static const u_vtbl_{} u_vtbl_{}__{} = {{ {} }};",
                trait_name,
                trait_name,
                concrete,
                entries.join(", ")
            ));
        }
        self.out.push('\n');
    }

    fn emit_struct_helper_protos(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED u_type_{0} u_clone_{0}(const u_type_{0}* src);",
                        s.name
                    ));
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED void u_drop_{0}(u_type_{0}* s);",
                        s.name
                    ));
                }
                Declaration::Enum(e) => {
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED u_type_{0} u_clone_{0}(const u_type_{0}* src);",
                        e.name
                    ));
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED void u_drop_{0}(u_type_{0}* s);",
                        e.name
                    ));
                }
                _ => {}
            }
        }
        let tuple_types = self.tuple_types.clone();
        for elems in &tuple_types {
            let m = mangle_type(&Type::Tuple(elems.clone()));
            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED u_tup_{0} u_tup_clone_{0}(const u_tup_{0}* src);",
                m
            ));
            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_tup_drop_{0}(u_tup_{0}* t);",
                m
            ));
        }
        let future_types = self.future_types.clone();
        for inner in future_types {
            let m = mangle_type(&inner);
            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_future_drop_{0}(u_future_{0}** fp);",
                m
            ));
        }
    }

    fn emit_box_helpers(&mut self) {
        let box_types = self.box_types.clone();
        for inner in box_types {
            let m = mangle_type(&inner);
            let cty = self.type_to_c(&inner);
            self.emit_line(&format!("static inline U_MAYBE_UNUSED {0}* u_box_new_{1}({0} val) {{", cty, m));
            self.indent += 1;
            self.emit_line(&format!("{0}* p = ({0}*)u_alloc(sizeof({0}));", cty));
            self.emit_line("*p = val;");
            self.emit_line("return p;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED {0}* u_box_clone_{1}({0}* const* src) {{",
                cty, m
            ));
            self.indent += 1;
            self.emit_line("if (!src || !*src) return NULL;");
            let clone_inner = self.emit_clone_expr("(**src)", &inner);
            self.emit_line(&format!("return u_box_new_{}({});", m, clone_inner));
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!("static inline U_MAYBE_UNUSED void u_box_drop_{1}({0}** p) {{", cty, m));
            self.indent += 1;
            self.emit_line("if (p && *p) {");
            self.indent += 1;
            if self.type_info.type_needs_drop(&inner) {
                let drop_call = self.emit_drop_call("*p", &inner);
                self.emit_line(&drop_call);
            }
            self.emit_line("u_dealloc(*p);");
            self.emit_line("*p = NULL;");
            self.indent -= 1;
            self.emit_line("}");
            self.indent -= 1;
            self.emit_line("}\n");
        }
    }

    fn emit_vec_helpers(&mut self) {
        let vec_types = self.vec_types.clone();
        for elem in vec_types {
            let m = mangle_type(&elem);
            let cty = self.type_to_c(&elem);
            let needs_drop = self.type_info.type_needs_drop(&elem);

            self.emit_line(&format!("static inline U_MAYBE_UNUSED u_vec_{0} u_vec_new_{0}(void) {{", m));
            self.indent += 1;
            self.emit_line(&format!("u_vec_{} v = {{ NULL, 0, 0 }};", m));
            self.emit_line("return v;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_vec_push_{0}(u_vec_{0}* v, {1} val) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (v->len == v->cap) {");
            self.indent += 1;
            self.emit_line("size_t new_cap = v->cap ? v->cap * 2 : 4;");
            self.emit_line(&format!(
                "v->data = ({0}*)u_realloc(v->data, new_cap * sizeof({0}));",
                cty
            ));
            self.emit_line("v->cap = new_cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("v->data[v->len++] = val;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED {1} u_vec_pop_{0}(u_vec_{0}* v) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (v->len == 0) { fprintf(stderr, \"u runtime panic: pop on empty Vec\\n\"); abort(); }");
            self.emit_line("return v->data[--v->len];");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED {1}* u_vec_at_{0}(const u_vec_{0}* v, int64_t idx) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (idx < 0 || (size_t)idx >= v->len) { u__vec_oob_panic(idx, v->len); }");
            self.emit_line("return &v->data[(size_t)idx];");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_vec_clear_{0}(u_vec_{0}* v) {{",
                m
            ));
            self.indent += 1;
            if needs_drop {
                self.emit_line("for (size_t i = 0; i < v->len; i++) {");
                self.indent += 1;
                let dcall = self.emit_drop_call("&v->data[i]", &elem);
                self.emit_line(&dcall);
                self.indent -= 1;
                self.emit_line("}");
            }
            self.emit_line("v->len = 0;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_vec_drop_{0}(u_vec_{0}* v) {{",
                m
            ));
            self.indent += 1;
            self.emit_line("if (!v) return;");
            self.emit_line(&format!("u_vec_clear_{}(v);", m));
            self.emit_line("if (v->data) { u_dealloc(v->data); v->data = NULL; }");
            self.emit_line("v->cap = 0;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED u_vec_{0} u_vec_clone_{0}(const u_vec_{0}* src) {{",
                m
            ));
            self.indent += 1;
            self.emit_line(&format!("u_vec_{0} dst = u_vec_new_{0}();", m));
            self.emit_line("if (src->len > 0) {");
            self.indent += 1;
            self.emit_line(&format!(
                "dst.data = ({0}*)u_alloc(src->len * sizeof({0}));",
                cty
            ));
            self.emit_line("dst.cap = src->len;");
            if !needs_drop {
                self.emit_line(&format!(
                    "memcpy(dst.data, src->data, src->len * sizeof({}));",
                    cty
                ));
            } else {
                self.emit_line("for (size_t i = 0; i < src->len; i++) {");
                self.indent += 1;
                let cloned_elem = self.emit_clone_expr("(src->data[i])", &elem);
                self.emit_line(&format!("dst.data[i] = {};", cloned_elem));
                self.indent -= 1;
                self.emit_line("}");
            }
            self.emit_line("dst.len = src->len;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return dst;");
            self.indent -= 1;
            self.emit_line("}\n");
        }
        if self.vec_types_seen.contains("String") {
            self.out.push_str(
                r#"static inline U_MAYBE_UNUSED u_vec_String u_str_split(const u_string_t* s, const u_string_t* sep) {
    u_vec_String out = u_vec_new_String();
    if (!s || !s->data) return out;
    if (!sep || !sep->data || sep->len == 0) {
        u_vec_push_String(&out, u_string_clone(s));
        return out;
    }
    size_t start = 0;
    size_t i = 0;
    while (i + sep->len <= s->len) {
        if (memcmp(s->data + i, sep->data, sep->len) == 0) {
            u_vec_push_String(&out, u_str_slice(s, (int64_t)start, (int64_t)i));
            i += sep->len;
            start = i;
        } else {
            i++;
        }
    }
    u_vec_push_String(&out, u_str_slice(s, (int64_t)start, (int64_t)s->len));
    return out;
}

static inline U_MAYBE_UNUSED u_vec_String u_env_args(void) {
    u_vec_String out = u_vec_new_String();
    for (int i = 0; i < u__argc; i++) {
        u_vec_push_String(&out, u_string_from(u__argv && u__argv[i] ? u__argv[i] : ""));
    }
    return out;
}

"#,
            );
            if self.uses_fs_os {
                self.out.push_str(
                    r#"static inline U_MAYBE_UNUSED u_vec_String u_fs_read_dir_raw(const u_string_t* path) {
    u_vec_String out = u_vec_new_String();
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data || path->len == 0) {
        u__io_last_errno = EINVAL;
        return out;
    }
#ifdef _WIN32
    char last_ch = path->data[path->len - 1];
    bool has_sep = (last_ch == '/' || last_ch == '\\');
    size_t pat_len = path->len + (has_sep ? 1u : 2u);
    char* pattern = (char*)u_alloc(pat_len + 1u);
    memcpy(pattern, path->data, path->len);
    if (!has_sep) {
        pattern[path->len] = '\\';
        pattern[path->len + 1u] = '*';
    } else {
        pattern[path->len] = '*';
    }
    pattern[pat_len] = '\0';
    WIN32_FIND_DATAA ffd;
    HANDLE h = FindFirstFileA(pattern, &ffd);
    u_dealloc(pattern);
    if (h == INVALID_HANDLE_VALUE) {
        DWORD err = GetLastError();
        if (err == ERROR_FILE_NOT_FOUND && u_fs_is_dir_raw(path)) {
            u__io_last_ok = true;
            u__io_last_errno = 0;
            return out;
        }
        u__io_last_errno = (int32_t)((err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) ? ENOENT : EIO);
        return out;
    }
    do {
        if (strcmp(ffd.cFileName, ".") != 0 && strcmp(ffd.cFileName, "..") != 0) {
            u_vec_push_String(&out, u_string_from(ffd.cFileName));
        }
    } while (FindNextFileA(h, &ffd) != 0);
    DWORD end_err = GetLastError();
    FindClose(h);
    if (end_err != ERROR_NO_MORE_FILES) {
        u__io_last_errno = EIO;
        return out;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
#else
    errno = 0;
    DIR* dir = opendir(path->data);
    if (!dir) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return out;
    }
    struct dirent* ent;
    while ((ent = readdir(dir)) != NULL) {
        if (strcmp(ent->d_name, ".") != 0 && strcmp(ent->d_name, "..") != 0) {
            u_vec_push_String(&out, u_string_from(ent->d_name));
        }
    }
    closedir(dir);
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
#endif
}

"#,
                );
            }
            if self.uses_net {
                self.out.push_str(
                    r#"static inline U_MAYBE_UNUSED u_vec_String u_net_dns_resolve(const u_string_t* host) {
    u_vec_String out = u_vec_new_String();
    u__io_last_ok = false;
    u__io_last_errno = 0;
#if defined(__wasi__)
    (void)host;
    u__io_last_errno = EIO;
    return out;
#else
    if (!host || !host->data || host->data[0] == '\0') {
        u__io_last_errno = EINVAL;
        return out;
    }
    u_net_init();
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo* res = NULL;
    if (getaddrinfo(host->data, NULL, &hints, &res) != 0 || !res) {
        u__io_last_errno = u_net_last_err();
        return out;
    }
    for (struct addrinfo* rp = res; rp != NULL; rp = rp->ai_next) {
        char num[NI_MAXHOST];
        if (getnameinfo(rp->ai_addr, (u_socklen_t)rp->ai_addrlen, num, (u_socklen_t)sizeof(num), NULL, 0, NI_NUMERICHOST) == 0) {
            u_string_t cand = u_string_from(num);
            bool dup = false;
            for (size_t i = 0; i < out.len; i++) {
                if (u_string_eq(&out.data[i], &cand)) {
                    dup = true;
                    break;
                }
            }
            if (dup) {
                u_string_drop(&cand);
            } else {
                u_vec_push_String(&out, cand);
            }
        }
    }
    freeaddrinfo(res);
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
#endif
}

"#,
                );
            }
        }
        if self.vec_types_seen.contains("u8") {
            self.out.push_str(
                r#"static inline U_MAYBE_UNUSED u_vec_u8 u_fs_read_bytes_raw(const u_string_t* path) {
    u_vec_u8 out = u_vec_new_u8();
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data) {
        u__io_last_errno = EINVAL;
        return out;
    }
    errno = 0;
    FILE* f = fopen(path->data, "rb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return out;
    }
    if (u_fseek64(f, 0, SEEK_END) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return out;
    }
    int64_t sz = u_ftell64(f);
    if (sz < 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return out;
    }
    if ((uint64_t)sz > (uint64_t)SIZE_MAX) {
        u__io_last_errno = ERANGE;
        fclose(f);
        return out;
    }
    if (u_fseek64(f, 0, SEEK_SET) != 0) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        fclose(f);
        return out;
    }
    if (sz == 0) {
        fclose(f);
        u__io_last_ok = true;
        u__io_last_errno = 0;
        return out;
    }
    size_t want = (size_t)sz;
    uint8_t* buf = (uint8_t*)u_alloc(want);
    size_t nread = fread(buf, 1, want, f);
    int read_err = ferror(f);
    int saved_err = errno;
    fclose(f);
    if (read_err) {
        u_dealloc(buf);
        u__io_last_errno = (int32_t)(saved_err ? saved_err : EIO);
        return out;
    }
    out.data = buf;
    out.len = nread;
    out.cap = want;
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
}

static inline U_MAYBE_UNUSED bool u_fs_write_bytes_raw(const u_string_t* path, const u_vec_u8* data) {
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (!path || !path->data || !data) {
        u__io_last_errno = EINVAL;
        return false;
    }
    errno = 0;
    FILE* f = fopen(path->data, "wb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return false;
    }
    size_t written = (data->len > 0 && data->data) ? fwrite(data->data, 1, data->len, f) : 0;
    int write_err = (written != data->len) ? (errno ? errno : EIO) : 0;
    errno = 0;
    int rc = fclose(f);
    int close_err = (rc != 0) ? (errno ? errno : EIO) : 0;
    if (write_err || close_err) {
        u__io_last_errno = (int32_t)(write_err ? write_err : close_err);
        return false;
    }
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return true;
}

"#,
            );
            if self.uses_crypto_rand {
                self.out.push_str(
                    r#"static inline U_MAYBE_UNUSED u_vec_u8 u_crypto_random_bytes_raw(int64_t n) {
    u_vec_u8 out = u_vec_new_u8();
    u__io_last_ok = false;
    u__io_last_errno = 0;
    if (n < 0 || n > 67108864LL) {
        u__io_last_errno = EINVAL;
        return out;
    }
    if (n == 0) {
        u__io_last_ok = true;
        u__io_last_errno = 0;
        return out;
    }
#if defined(__wasi__)
    u__io_last_errno = EIO;
    return out;
#elif defined(_WIN32)
    if (!u__bcrypt_tried) {
        u__bcrypt_tried = 1;
        HMODULE hmod = LoadLibraryA("bcrypt.dll");
        if (hmod) {
            FARPROC proc = GetProcAddress(hmod, "BCryptGenRandom");
            if (proc) {
                u_bcrypt_gen_random_fn fn = NULL;
                memcpy(&fn, &proc, sizeof(fn));
                u__bcrypt_gen_random = fn;
            }
        }
    }
    if (!u__bcrypt_gen_random) {
        u__io_last_errno = EIO;
        return out;
    }
    size_t want = (size_t)n;
    uint8_t* buf = (uint8_t*)u_alloc(want);
    LONG status = u__bcrypt_gen_random(NULL, (PUCHAR)buf, (ULONG)want, 0x00000002UL);
    if (status != 0) {
        u_dealloc(buf);
        u__io_last_errno = EIO;
        return out;
    }
    out.data = buf;
    out.len = want;
    out.cap = want;
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
#else
    errno = 0;
    FILE* f = fopen("/dev/urandom", "rb");
    if (!f) {
        u__io_last_errno = (int32_t)(errno ? errno : EIO);
        return out;
    }
    size_t want = (size_t)n;
    uint8_t* buf = (uint8_t*)u_alloc(want);
    size_t got = 0;
    while (got < want) {
        size_t r = fread(buf + got, 1, want - got, f);
        if (r == 0) {
            int saved = errno;
            fclose(f);
            u_dealloc(buf);
            u__io_last_errno = (int32_t)(saved ? saved : EIO);
            return out;
        }
        got += r;
    }
    fclose(f);
    out.data = buf;
    out.len = want;
    out.cap = want;
    u__io_last_ok = true;
    u__io_last_errno = 0;
    return out;
#endif
}

"#,
                );
            }
        }
    }

    fn emit_hashmap_helpers(&mut self) {
        let map_types = self.map_types.clone();
        for (k, v) in map_types {
            let mk = mangle_type(&k);
            let mv = mangle_type(&v);
            let tag = format!("{}_{}", mk, mv);
            let ck = self.type_to_c(&k);
            let cv = self.type_to_c(&v);
            let k_drop = self.type_info.type_needs_drop(&k);
            let v_drop = self.type_info.type_needs_drop(&v);

            let (hash_fn, eq_fn) = match k {
                Type::OwnedStr => ("u_hash_string", "u_string_eq"),
                Type::Str => ("u_hash_str", "u_eq_str"),
                Type::Bool => ("u_hash_bool", "u_eq_bool"),
                Type::I8 => ("u_hash_i8", "u_eq_i8"),
                Type::I16 => ("u_hash_i16", "u_eq_i16"),
                Type::I32 => ("u_hash_i32", "u_eq_i32"),
                Type::I64 => ("u_hash_i64", "u_eq_i64"),
                Type::U8 => ("u_hash_u8", "u_eq_u8"),
                Type::U16 => ("u_hash_u16", "u_eq_u16"),
                Type::U32 => ("u_hash_u32", "u_eq_u32"),
                Type::U64 => ("u_hash_u64", "u_eq_u64"),
                Type::Char => ("u_hash_char", "u_eq_char"),
                Type::USize => ("u_hash_usize", "u_eq_usize"),
                Type::F32 => ("u_hash_f32", "u_eq_f32"),
                Type::F64 => ("u_hash_f64", "u_eq_f64"),
                Type::Ptr => ("u_hash_ptr", "u_eq_ptr"),
                ref other => panic!("unsupported HashMap key type in C99 codegen: {other}"),
            };

            self.emit_line(&format!("static inline U_MAYBE_UNUSED u_hm_{0} u_hm_new_{0}(void) {{", tag));
            self.indent += 1;
            self.emit_line(&format!("u_hm_{} m = {{ NULL, 0, 0, 0 }};", tag));
            self.emit_line("return m;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_hm_grow_{0}(u_hm_{0}* m, size_t new_cap) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line("if (m->cap > 0 && new_cap == m->cap * 2 && (m->len + 1) * 10 < m->cap * 7) {");
            self.indent += 1;
            self.emit_line("new_cap = m->cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line(&format!(
                "u_hm_slot_{0}* ns = (u_hm_slot_{0}*)u_alloc(new_cap * sizeof(u_hm_slot_{0}));",
                tag
            ));
            self.emit_line(&format!("memset(ns, 0, new_cap * sizeof(u_hm_slot_{}));", tag));
            self.emit_line("for (size_t i = 0; i < m->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[i].state == 1) {");
            self.indent += 1;
            self.emit_line(&format!("size_t idx = (size_t)({}(&m->slots[i].key) & (new_cap - 1u));", hash_fn));
            self.emit_line("while (ns[idx].state == 1) idx = (idx + 1u) & (new_cap - 1u);");
            self.emit_line("ns[idx] = m->slots[i];");
            self.indent -= 1;
            self.emit_line("}");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("if (m->slots) u_dealloc(m->slots);");
            self.emit_line("m->slots = ns;");
            self.emit_line("m->cap = new_cap;");
            self.emit_line("m->tombs = 0;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_hm_insert_{0}(u_hm_{0}* m, {1} key, {2} val) {{",
                tag, ck, cv
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0 || (m->len + m->tombs + 1) * 10 >= m->cap * 7) {");
            self.indent += 1;
            self.emit_line(&format!("u_hm_grow_{}(m, m->cap ? m->cap * 2 : 8);", tag));
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line(&format!("size_t idx = (size_t)({}(&key) & (m->cap - 1u));", hash_fn));
            self.emit_line("size_t first_tomb = m->cap;");
            self.emit_line("while (m->slots[idx].state != 0) {");
            self.indent += 1;
            self.emit_line(&format!("if (m->slots[idx].state == 1 && {}(&m->slots[idx].key, &key)) {{", eq_fn));
            self.indent += 1;
            if k_drop {
                let dk = self.emit_drop_call("&key", &k);
                self.emit_line(&dk);
            }
            if v_drop {
                let dv = self.emit_drop_call("&m->slots[idx].val", &v);
                self.emit_line(&dv);
            }
            self.emit_line("m->slots[idx].val = val;");
            self.emit_line("return;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("if (m->slots[idx].state == 2 && first_tomb == m->cap) first_tomb = idx;");
            self.emit_line("idx = (idx + 1u) & (m->cap - 1u);");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("size_t dst;");
            self.emit_line("if (first_tomb < m->cap) {");
            self.indent += 1;
            self.emit_line("dst = first_tomb;");
            self.emit_line("m->tombs--;");
            self.indent -= 1;
            self.emit_line("} else {");
            self.indent += 1;
            self.emit_line("dst = idx;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("m->slots[dst].key = key;");
            self.emit_line("m->slots[dst].val = val;");
            self.emit_line("m->slots[dst].state = 1;");
            self.emit_line("m->len++;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED bool u_hm_contains_{0}(const u_hm_{0}* m, {1} const* key) {{",
                tag, ck
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0) return false;");
            self.emit_line(&format!("size_t idx = (size_t)({}(key) & (m->cap - 1u));", hash_fn));
            self.emit_line("for (size_t n = 0; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0) return false;");
            self.emit_line(&format!("if (m->slots[idx].state == 1 && {}(&m->slots[idx].key, key)) return true;", eq_fn));
            self.emit_line("idx = (idx + 1u) & (m->cap - 1u);");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return false;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED {2} u_hm_get_or_{0}(const u_hm_{0}* m, {1} const* key, {2} def_val) {{",
                tag, ck, cv
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0) return def_val;");
            self.emit_line(&format!("size_t idx = (size_t)({}(key) & (m->cap - 1u));", hash_fn));
            self.emit_line("for (size_t n = 0; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0) return def_val;");
            self.emit_line(&format!("if (m->slots[idx].state == 1 && {}(&m->slots[idx].key, key)) {{", eq_fn));
            self.indent += 1;
            if v_drop {
                let ddef = self.emit_drop_call("&def_val", &v);
                self.emit_line(&ddef);
                let cv_clone = self.emit_clone_expr("(m->slots[idx].val)", &v);
                self.emit_line(&format!("return {};", cv_clone));
            } else {
                self.emit_line("return m->slots[idx].val;");
            }
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("idx = (idx + 1u) & (m->cap - 1u);");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return def_val;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED bool u_hm_remove_{0}(u_hm_{0}* m, {1} const* key) {{",
                tag, ck
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0) return false;");
            self.emit_line(&format!("size_t idx = (size_t)({}(key) & (m->cap - 1u));", hash_fn));
            self.emit_line("for (size_t n = 0; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0) return false;");
            self.emit_line(&format!("if (m->slots[idx].state == 1 && {}(&m->slots[idx].key, key)) {{", eq_fn));
            self.indent += 1;
            if k_drop {
                let dk = self.emit_drop_call("&m->slots[idx].key", &k);
                self.emit_line(&dk);
            }
            if v_drop {
                let dv = self.emit_drop_call("&m->slots[idx].val", &v);
                self.emit_line(&dv);
            }
            self.emit_line("m->slots[idx].state = 2;");
            self.emit_line("m->len--;");
            self.emit_line("m->tombs++;");
            self.emit_line("return true;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("idx = (idx + 1u) & (m->cap - 1u);");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return false;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_hm_clear_{0}(u_hm_{0}* m) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line("for (size_t i = 0; i < m->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[i].state == 1) {");
            self.indent += 1;
            if k_drop {
                let dk = self.emit_drop_call("&m->slots[i].key", &k);
                self.emit_line(&dk);
            }
            if v_drop {
                let dv = self.emit_drop_call("&m->slots[i].val", &v);
                self.emit_line(&dv);
            }
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("m->slots[i].state = 0;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("m->len = 0;");
            self.emit_line("m->tombs = 0;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_hm_drop_{0}(u_hm_{0}* m) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line("if (!m) return;");
            self.emit_line(&format!("u_hm_clear_{}(m);", tag));
            self.emit_line("if (m->slots) { u_dealloc(m->slots); m->slots = NULL; }");
            self.emit_line("m->cap = 0;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED u_hm_{0} u_hm_clone_{0}(const u_hm_{0}* src) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line(&format!("u_hm_{0} dst = u_hm_new_{0}();", tag));
            self.emit_line("if (src->len > 0) {");
            self.indent += 1;
            self.emit_line("size_t init_cap = 8;");
            self.emit_line("while ((src->len + 1) * 10 >= init_cap * 7) init_cap *= 2;");
            self.emit_line(&format!("u_hm_grow_{}(&dst, init_cap);", tag));
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("for (size_t i = 0; i < src->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (src->slots[i].state == 1) {");
            self.indent += 1;
            let ck_clone = self.emit_clone_expr("(src->slots[i].key)", &k);
            let cv_clone = self.emit_clone_expr("(src->slots[i].val)", &v);
            self.emit_line(&format!(
                "u_hm_insert_{}(&dst, {}, {});",
                tag, ck_clone, cv_clone
            ));
            self.indent -= 1;
            self.emit_line("}");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return dst;");
            self.indent -= 1;
            self.emit_line("}\n");

            let mk = mangle_type(&k);
            if self.vec_types_seen.contains(&mk) {
                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED u_vec_{0} u_hm_keys_{1}(const u_hm_{1}* m) {{",
                    mk, tag
                ));
                self.indent += 1;
                self.emit_line(&format!("u_vec_{0} out = u_vec_new_{0}();", mk));
                self.emit_line("if (!m || m->len == 0) return out;");
                self.emit_line(&format!(
                    "out.data = ({0}*)u_alloc(m->len * sizeof({0}));",
                    ck
                ));
                self.emit_line("out.cap = m->len;");
                self.emit_line("for (size_t i = 0; i < m->cap; i++) {");
                self.indent += 1;
                self.emit_line("if (m->slots[i].state == 1) {");
                self.indent += 1;
                let k_val = if k_drop {
                    self.emit_clone_expr("m->slots[i].key", &k)
                } else {
                    "m->slots[i].key".to_string()
                };
                self.emit_line(&format!("out.data[out.len++] = {};", k_val));
                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}");
                self.emit_line("return out;");
                self.indent -= 1;
                self.emit_line("}\n");
            }

            let pair_ty = Type::Tuple(vec![k.clone(), v.clone()]);
            let mp = mangle_type(&pair_ty);
            if self.vec_types_seen.contains(&mp) && self.tuple_types_seen.contains(&mp) {
                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED u_vec_{0} u_hm_entries_{1}(const u_hm_{1}* m) {{",
                    mp, tag
                ));
                self.indent += 1;
                self.emit_line(&format!("u_vec_{0} out = u_vec_new_{0}();", mp));
                self.emit_line("if (!m || m->len == 0) return out;");
                self.emit_line(&format!(
                    "out.data = (u_tup_{0}*)u_alloc(m->len * sizeof(u_tup_{0}));",
                    mp
                ));
                self.emit_line("out.cap = m->len;");
                self.emit_line("for (size_t i = 0; i < m->cap; i++) {");
                self.indent += 1;
                self.emit_line("if (m->slots[i].state == 1) {");
                self.indent += 1;
                self.emit_line(&format!("u_tup_{} pair;", mp));
                let k_val = if k_drop {
                    self.emit_clone_expr("m->slots[i].key", &k)
                } else {
                    "m->slots[i].key".to_string()
                };
                let v_val = if v_drop {
                    self.emit_clone_expr("m->slots[i].val", &v)
                } else {
                    "m->slots[i].val".to_string()
                };
                self.emit_line(&format!("pair.f0 = {};", k_val));
                self.emit_line(&format!("pair.f1 = {};", v_val));
                self.emit_line("out.data[out.len++] = pair;");
                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}");
                self.emit_line("return out;");
                self.indent -= 1;
                self.emit_line("}\n");
            }
        }
    }

    fn emit_struct_helpers(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    // Clone helper
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED u_type_{0} u_clone_{0}(const u_type_{0}* src) {{",
                        s.name
                    ));
                    self.indent += 1;
                    self.emit_line(&format!("u_type_{} dst;", s.name));
                    if s.fields.is_empty() {
                        self.emit_line("dst._empty = src->_empty;");
                    } else {
                        for f in &s.fields {
                            let fname = c_ident(&f.name);
                            let rhs = self.emit_clone_expr(&format!("(src->{})", fname), &f.ty);
                            self.emit_line(&format!("dst.{} = {};", fname, rhs));
                        }
                    }
                    self.emit_line("return dst;");
                    self.indent -= 1;
                    self.emit_line("}");

                    // Drop helper
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED void u_drop_{0}(u_type_{0}* s) {{",
                        s.name
                    ));
                    self.indent += 1;
                    self.emit_line("(void)s;");
                    for f in s.fields.iter().rev() {
                        if self.type_info.type_needs_drop(&f.ty) {
                            let fname = c_ident(&f.name);
                            let call = self.emit_drop_call(&format!("(&s->{})", fname), &f.ty);
                            self.emit_line(&call);
                        }
                    }
                    self.indent -= 1;
                    self.emit_line("}\n");
                }
                Declaration::Enum(e) => {
                    // Variant constructors
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            self.emit_line(&format!(
                                "static inline U_MAYBE_UNUSED u_type_{0} u_make_{0}__{1}({2}) {{",
                                e.name,
                                v.name,
                                self.param_to_c("val", pty)
                            ));
                            self.indent += 1;
                            self.emit_line(&format!("u_type_{} e;", e.name));
                            self.emit_line(&format!("e.tag = {};", tag));
                            self.emit_line(&format!("e.data.v{} = val;", tag));
                            self.emit_line("return e;");
                            self.indent -= 1;
                            self.emit_line("}");
                        } else {
                            self.emit_line(&format!(
                                "static inline U_MAYBE_UNUSED u_type_{0} u_make_{0}__{1}(void) {{",
                                e.name, v.name
                            ));
                            self.indent += 1;
                            self.emit_line(&format!("u_type_{} e;", e.name));
                            self.emit_line("memset(&e, 0, sizeof(e));");
                            self.emit_line(&format!("e.tag = {};", tag));
                            self.emit_line("return e;");
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                    }

                    // Clone helper
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED u_type_{0} u_clone_{0}(const u_type_{0}* src) {{",
                        e.name
                    ));
                    self.indent += 1;
                    self.emit_line(&format!("u_type_{} dst;", e.name));
                    self.emit_line("memset(&dst, 0, sizeof(dst));");
                    self.emit_line("dst.tag = src->tag;");
                    self.emit_line("switch (src->tag) {");
                    self.indent += 1;
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            let cloned = self.emit_clone_expr(&format!("(src->data.v{})", tag), pty);
                            self.emit_line(&format!("case {}: dst.data.v{} = {}; break;", tag, tag, cloned));
                        }
                    }
                    self.emit_line("default: break;");
                    self.indent -= 1;
                    self.emit_line("}");
                    self.emit_line("return dst;");
                    self.indent -= 1;
                    self.emit_line("}");

                    // Drop helper
                    self.emit_line(&format!(
                        "static inline U_MAYBE_UNUSED void u_drop_{0}(u_type_{0}* s) {{",
                        e.name
                    ));
                    self.indent += 1;
                    self.emit_line("if (!s) return;");
                    self.emit_line("switch (s->tag) {");
                    self.indent += 1;
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            if self.type_info.type_needs_drop(pty) {
                                let dcall = self.emit_drop_call(&format!("&s->data.v{}", tag), pty);
                                self.emit_line(&format!("case {}: {} break;", tag, dcall));
                            }
                        }
                    }
                    self.emit_line("default: break;");
                    self.indent -= 1;
                    self.emit_line("}");
                    self.emit_line("s->tag = -1;");
                    self.indent -= 1;
                    self.emit_line("}\n");
                }
                _ => {}
            }
        }
        let tuple_types = self.tuple_types.clone();
        for elems in &tuple_types {
            let m = mangle_type(&Type::Tuple(elems.clone()));
            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED u_tup_{0} u_tup_clone_{0}(const u_tup_{0}* src) {{",
                m
            ));
            self.indent += 1;
            self.emit_line(&format!("u_tup_{} dst;", m));
            if elems.is_empty() {
                self.emit_line("dst._empty = src->_empty;");
            } else {
                for (i, elem) in elems.iter().enumerate() {
                    let rhs = self.emit_clone_from_ptr(&format!("&src->f{}", i), elem);
                    self.emit_line(&format!("dst.f{} = {};", i, rhs));
                }
            }
            self.emit_line("return dst;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "static inline U_MAYBE_UNUSED void u_tup_drop_{0}(u_tup_{0}* t) {{",
                m
            ));
            self.indent += 1;
            self.emit_line("(void)t;");
            for (i, elem) in elems.iter().enumerate().rev() {
                if self.type_info.type_needs_drop(elem) {
                    let call = self.emit_drop_call(&format!("&t->f{}", i), elem);
                    self.emit_line(&call);
                }
            }
            self.indent -= 1;
            self.emit_line("}\n");
        }
    }

    fn emit_future_helpers(&mut self) {
        let future_types = self.future_types.clone();
        for inner in future_types {
            let m = mangle_type(&inner);
            if inner == Type::Void {
                self.emit_line(&format!("struct u_future_{} {{", m));
                self.indent += 1;
                self.emit_line("u_future_hdr_t hdr;");
                self.indent -= 1;
                self.emit_line("};");

                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED void u_future_await_{0}(u_future_{0}* f) {{",
                    m
                ));
                self.indent += 1;
                self.emit_line("if (!f) return;");
                self.emit_line("u_async_await_flag(&f->hdr.done);");
                self.emit_line("u_dealloc(f);");
                self.indent -= 1;
                self.emit_line("}");

                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED void u_future_drop_{0}(u_future_{0}** fp) {{",
                    m
                ));
                self.indent += 1;
                self.emit_line(&format!(
                    "if (fp && *fp) {{ u_future_await_{}(*fp); *fp = NULL; }}",
                    m
                ));
                self.indent -= 1;
                self.emit_line("}\n");
            } else {
                let cty = self.type_to_c(&inner);
                self.emit_line(&format!("struct u_future_{} {{", m));
                self.indent += 1;
                self.emit_line("u_future_hdr_t hdr;");
                self.emit_line(&format!("{};", self.param_to_c("result", &inner)));
                self.indent -= 1;
                self.emit_line("};");

                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED {1} u_future_await_{0}(u_future_{0}* f) {{",
                    m, cty
                ));
                self.indent += 1;
                self.emit_line(
                    "if (!f) { fprintf(stderr, \"u async runtime: await on null future\\n\"); abort(); }",
                );
                self.emit_line("u_async_await_flag(&f->hdr.done);");
                self.emit_line(&format!("{} = f->result;", self.param_to_c("__res", &inner)));
                self.emit_line("u_dealloc(f);");
                self.emit_line("return __res;");
                self.indent -= 1;
                self.emit_line("}");

                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED void u_future_drop_{0}(u_future_{0}** fp) {{",
                    m
                ));
                self.indent += 1;
                self.emit_line("if (fp && *fp) {");
                self.indent += 1;
                self.emit_line(&format!(
                    "{} = u_future_await_{}(*fp);",
                    self.param_to_c("__res", &inner),
                    m
                ));
                if self.type_info.type_needs_drop(&inner) {
                    let dcall = self.emit_drop_call("&__res", &inner);
                    self.emit_line(&dcall);
                } else {
                    self.emit_line("(void)__res;");
                }
                self.emit_line("*fp = NULL;");
                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}\n");
            }
        }
    }

    fn emit_actor_defs(&mut self, program: &Program) {
        for decl in &program.declarations {
            if let Declaration::Actor(a) = decl {
                self.emit_line(&format!("typedef struct u_actor_{0} {{", a.name));
                self.indent += 1;
                self.emit_line("u_actor_mbox_t mbox;");
                for sv in &a.state_vars {
                    let ty = self
                        .type_info
                        .var_types
                        .get(&sv.id)
                        .cloned()
                        .unwrap_or(Type::I32);
                    self.emit_line(&format!("{};", self.param_to_c(&sv.name, &ty)));
                }
                self.indent -= 1;
                self.emit_line(&format!("}} u_actor_{};", a.name));

                // Actor state destructor invoked during u_actor_drain_and_shutdown()
                self.emit_line(&format!(
                    "static U_MAYBE_UNUSED void u_actor_drop_{}(void* __raw) {{",
                    a.name
                ));
                self.indent += 1;
                self.emit_line(&format!(
                    "u_actor_{0}* self = (u_actor_{0}*)__raw;",
                    a.name
                ));
                self.emit_line("(void)self;");
                for sv in a.state_vars.iter().rev() {
                    let ty = self
                        .type_info
                        .var_types
                        .get(&sv.id)
                        .cloned()
                        .unwrap_or(Type::I32);
                    if self.type_info.type_needs_drop(&ty) {
                        let dcall = self.emit_drop_call(&format!("(&self->{})", sv.name), &ty);
                        self.emit_line(&dcall);
                    }
                }
                self.indent -= 1;
                self.emit_line("}");

                // Spawn constructor: tracked via u_alloc and registered for clean shutdown
                self.emit_line(&format!(
                    "static inline U_MAYBE_UNUSED u_actor_{0}* u_spawn_{0}(void) {{",
                    a.name
                ));
                self.indent += 1;
                self.emit_line(&format!(
                    "u_actor_{0}* self = (u_actor_{0}*)u_alloc(sizeof(u_actor_{0}));",
                    a.name
                ));
                self.emit_line(&format!("memset(self, 0, sizeof(u_actor_{}));", a.name));
                for sv in &a.state_vars {
                    let init = self.emit_expr(&sv.initializer);
                    self.flush_pre_stmts();
                    self.emit_line(&format!("self->{} = {};", sv.name, init));
                }
                self.emit_line(&format!(
                    "u_actor_registry_register(self, u_actor_drop_{});",
                    a.name
                ));
                self.emit_line("return self;");
                self.indent -= 1;
                self.emit_line("}\n");
            }
        }
    }

    fn emit_prototypes(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Function(f) => {
                    if f.name == "main" {
                        continue;
                    }
                    self.emit_line(&format!("{};", self.fn_signature(f, None, false)));
                }
                Declaration::Impl(imp) => {
                    for m in &imp.methods {
                        self.emit_line(&format!(
                            "{};",
                            self.fn_signature(m, Some(&imp.target_type), false)
                        ));
                    }
                }
                Declaration::Actor(a) => {
                    for m in &a.methods {
                        self.emit_line(&format!("{};", self.actor_impl_signature(m, &a.name)));
                        self.emit_line(&format!(
                            "{};",
                            self.fn_signature(m, Some(&a.name), true)
                        ));
                    }
                }
                _ => {}
            }
        }
        self.out.push('\n');
    }

    fn emit_closure_trampolines_and_defs(&mut self, program: &Program) {
        // 1. Collect all closure expressions in deterministic traversal order
        let mut closures: Vec<&Expression> = Vec::new();
        collect_closures_in_program(program, &mut closures);

        // 2. Emit closure env structs and forward-declare all lifted closure functions
        //    (so outer closures can construct inner/curried closures cleanly!)
        for cl_expr in &closures {
            if let Some(cinfo) = self.type_info.closure_info.get(&cl_expr.id).cloned() {
                if !cinfo.captures.is_empty() {
                    self.emit_line("typedef struct {");
                    self.indent += 1;
                    for (cap_name, cap_ty) in &cinfo.captures {
                        self.emit_line(&format!(
                            "{};",
                            self.param_to_c(&c_ident(cap_name), cap_ty)
                        ));
                    }
                    self.indent -= 1;
                    self.emit_line(&format!("}} u_env_{};", cl_expr.id));
                }
                let ret_c = self.type_to_c(&cinfo.return_type);
                let mut c_params = vec!["const void* __raw_env".to_string()];
                for p in &cinfo.params {
                    c_params.push(self.param_to_c(&c_ident(&p.name), &p.ty));
                }
                self.emit_line(&format!(
                    "static U_MAYBE_UNUSED {} u_closure_{}({});",
                    ret_c,
                    cl_expr.id,
                    c_params.join(", ")
                ));
            }
        }

        // 3. Emit static trampolines for top-level functions used as first-class values
        let mut fn_names: Vec<String> = self
            .type_info
            .fn_value_idents
            .values()
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        fn_names.sort();
        for fn_name in &fn_names {
            if let Some(sig) = self.type_info.functions.get(fn_name).cloned() {
                let ret_c = self.type_to_c(&sig.return_type);
                let mut c_params = vec!["const void* __env".to_string()];
                let mut call_args = Vec::new();
                for (i, pty) in sig.params.iter().enumerate() {
                    let pname = format!("__a{}", i);
                    c_params.push(self.param_to_c(&pname, pty));
                    call_args.push(pname);
                }
                self.emit_line(&format!(
                    "static U_MAYBE_UNUSED {} u_tramp_{}({}) {{",
                    ret_c,
                    fn_name,
                    c_params.join(", ")
                ));
                self.indent += 1;
                self.emit_line("(void)__env;");
                let target_sym = self.fn_c_name(fn_name);
                if sig.return_type == Type::Void {
                    self.emit_line(&format!("{}({});", target_sym, call_args.join(", ")));
                } else {
                    self.emit_line(&format!(
                        "return {}({});",
                        target_sym,
                        call_args.join(", ")
                    ));
                }
                self.indent -= 1;
                self.emit_line("}");
            }
        }

        // 4. Emit lifted closure bodies
        for cl_expr in &closures {
            let ExprKind::Closure { body, .. } = &cl_expr.kind else {
                continue;
            };
            let Some(cinfo) = self.type_info.closure_info.get(&cl_expr.id).cloned() else {
                continue;
            };

            let ret_c = self.type_to_c(&cinfo.return_type);
            let mut c_params = vec!["const void* __raw_env".to_string()];
            for p in &cinfo.params {
                c_params.push(self.param_to_c(&c_ident(&p.name), &p.ty));
            }
            self.emit_line(&format!(
                "static U_MAYBE_UNUSED {} u_closure_{}({}) {{",
                ret_c,
                cl_expr.id,
                c_params.join(", ")
            ));
            self.indent += 1;
            let saved_is_main = self.current_is_main;
            let saved_fn_return = self.current_fn_return.clone();
            let saved_actor_state = std::mem::take(&mut self.current_actor_state);
            let saved_decl_scopes = std::mem::take(&mut self.current_decl_scopes);
            self.current_is_main = false;
            self.current_fn_return = cinfo.return_type.clone();
            self.last_emitted_line = 0;
            self.push_decl_scope();
            for (cap_name, _) in &cinfo.captures {
                self.bind_var_decl(cap_name, cl_expr.id);
            }
            for p in &cinfo.params {
                self.bind_var_decl(&p.name, cl_expr.id);
            }
            if !cinfo.captures.is_empty() {
                self.emit_line(&format!("u_env_{} __env;", cl_expr.id));
                self.emit_line(&format!(
                    "memcpy(&__env, __raw_env, sizeof(u_env_{}));",
                    cl_expr.id
                ));
                for (cap_name, cap_ty) in &cinfo.captures {
                    let cname = c_ident(cap_name);
                    self.emit_line(&format!(
                        "{} = __env.{};",
                        self.param_to_c(&cname, cap_ty),
                        cname
                    ));
                    self.emit_line(&format!("(void){};", cname));
                }
            } else {
                self.emit_line("(void)__raw_env;");
            }
            for p in &cinfo.params {
                let cname = c_ident(&p.name);
                self.emit_line(&format!("(void){};", cname));
                if self.type_info.type_needs_drop(&p.ty) {
                    self.emit_drop_flag_decls(&p.name, &cname, &p.ty);
                }
            }
            self.emit_line_directive(body.span.line);

            let val = self.emit_expr(body);
            self.flush_pre_stmts();
            let drops = self
                .drop_plan
                .block_exit_drops
                .get(&(cl_expr.id, 0))
                .cloned()
                .unwrap_or_default();
            if cinfo.return_type == Type::Void {
                self.emit_line(&format!("{};", val));
                self.emit_drops(&drops);
            } else if drops.is_empty() {
                self.emit_line(&format!("return {};", val));
            } else {
                let rtmp = self.next_tmp("clret");
                self.emit_line(&format!(
                    "{} = {};",
                    self.param_to_c(&rtmp, &cinfo.return_type),
                    val
                ));
                self.emit_drops(&drops);
                self.emit_line(&format!("return {};", rtmp));
            }

            self.current_decl_scopes = saved_decl_scopes;
            self.current_is_main = saved_is_main;
            self.current_fn_return = saved_fn_return;
            self.current_actor_state = saved_actor_state;

            self.indent -= 1;
            self.emit_line("}\n");
        }
        if !fn_names.is_empty() || !closures.is_empty() {
            self.out.push('\n');
        }
    }

    fn emit_implementations(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Function(f) => self.emit_function(f, None, false),
                Declaration::Impl(imp) => {
                    for m in &imp.methods {
                        self.emit_function(m, Some(&imp.target_type), false);
                    }
                }
                Declaration::Actor(a) => {
                    self.current_actor_name = Some(a.name.clone());
                    self.current_actor_state =
                        a.state_vars.iter().map(|sv| sv.name.clone()).collect();
                    for m in &a.methods {
                        self.emit_actor_method(&a.name, m);
                    }
                    self.current_actor_name = None;
                    self.current_actor_state.clear();
                }
                _ => {}
            }
        }
    }

    fn actor_impl_signature(&self, f: &FunctionDecl, actor_name: &str) -> String {
        let ret = self.type_to_c(&f.return_type);
        let mut params = vec![format!("u_actor_{}* self", actor_name)];
        for p in &f.params {
            if p.is_self {
                continue;
            }
            params.push(self.param_to_c(&c_ident(&p.name), &p.ty));
        }
        format!(
            "static inline U_MAYBE_UNUSED {} u_actor_{}__{}_impl({})",
            ret,
            actor_name,
            f.name,
            params.join(", ")
        )
    }

    fn emit_actor_method(&mut self, actor_name: &str, m: &FunctionDecl) {
        self.current_is_main = false;
        self.current_fn_return = m.return_type.clone();
        self.last_emitted_line = 0;

        // 1. Synchronous internal implementation (invoked exclusively by mailbox pump or self-call)
        let impl_sig = self.actor_impl_signature(m, actor_name);
        self.emit_line(&format!("{} {{", impl_sig));
        self.indent += 1;
        self.push_decl_scope();
        self.emit_line("(void)self;");
        for p in &m.params {
            if !p.is_self {
                self.bind_var_decl(&p.name, m.id);
                let cname = c_ident(&p.name);
                self.emit_line(&format!("(void){};", cname));
                if self.type_info.type_needs_drop(&p.ty) {
                    self.emit_drop_flag_decls(&p.name, &cname, &p.ty);
                }
            }
        }
        for stmt in &m.body {
            self.emit_stmt(stmt);
        }
        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(m.id, 0)).cloned() {
            self.emit_drops(&drops);
        }
        self.pop_decl_scope();
        self.indent -= 1;
        self.emit_line("}");

        // 2. Typed mailbox message struct
        let non_self_params: Vec<&Param> = m.params.iter().filter(|p| !p.is_self).collect();
        let msg_ty = format!("u_actor_msg_{}__{}", actor_name, m.name);
        self.emit_line(&format!("typedef struct {} {{", msg_ty));
        self.indent += 1;
        self.emit_line("u_actor_msg_t base;");
        for p in &non_self_params {
            self.emit_line(&format!("{};", self.param_to_c(&c_ident(&p.name), &p.ty)));
        }
        if m.return_type != Type::Void {
            self.emit_line(&format!("{};", self.param_to_c("__reply", &m.return_type)));
        }
        self.indent -= 1;
        self.emit_line(&format!("}} {};", msg_ty));

        // 3. Mailbox dispatch callback executed serialized on the actor's pump
        let dispatch_fn = format!("u_actor_dispatch_{}__{}", actor_name, m.name);
        self.emit_line(&format!(
            "static U_MAYBE_UNUSED void {}(void* __raw_actor, void* __raw_msg) {{",
            dispatch_fn
        ));
        self.indent += 1;
        self.emit_line(&format!(
            "u_actor_{0}* __actor = (u_actor_{0}*)__raw_actor;",
            actor_name
        ));
        self.emit_line(&format!("{0}* __m = ({0}*)__raw_msg;", msg_ty));
        self.emit_line("(void)__m;");
        let mut call_args = vec!["__actor".to_string()];
        for p in &non_self_params {
            call_args.push(format!("__m->{}", c_ident(&p.name)));
        }
        if m.return_type == Type::Void {
            self.emit_line(&format!(
                "u_actor_{}__{}_impl({});",
                actor_name,
                m.name,
                call_args.join(", ")
            ));
        } else {
            self.emit_line(&format!(
                "__m->__reply = u_actor_{}__{}_impl({});",
                actor_name,
                m.name,
                call_args.join(", ")
            ));
        }
        self.indent -= 1;
        self.emit_line("}");

        // 4. Public mailbox-enqueueing method wrapper:
        //    - void methods: fire-and-forget `u_actor_post`
        //    - value-returning methods: FIFO request-reply `u_actor_call`
        let pub_sig = self.fn_signature(m, Some(actor_name), true);
        self.emit_line(&format!("{} {{", pub_sig));
        self.indent += 1;
        self.emit_line(&format!(
            "{0}* __m = ({0}*)u_alloc(sizeof({0}));",
            msg_ty
        ));
        self.emit_line(&format!("memset(__m, 0, sizeof({}));", msg_ty));
        self.emit_line(&format!("__m->base.dispatch = {};", dispatch_fn));
        self.emit_line("__m->base.actor = self;");
        for p in &non_self_params {
            let cname = c_ident(&p.name);
            self.emit_line(&format!("__m->{0} = {0};", cname));
        }
        if m.return_type == Type::Void {
            self.emit_line("u_actor_post(&self->mbox, &__m->base);");
        } else {
            self.emit_line("u_actor_call(&self->mbox, &__m->base);");
            self.emit_line(&format!(
                "{} = __m->__reply;",
                self.param_to_c("__res", &m.return_type)
            ));
            self.emit_line("u_dealloc(__m);");
            self.emit_line("return __res;");
        }
        self.indent -= 1;
        self.emit_line("}\n");
    }

    fn fn_c_name(&self, name: &str) -> String {
        if let Some(sym) = self.exported_fn_names.get(name) {
            sym.clone()
        } else {
            format!("u_fn_{}", name)
        }
    }

    fn fn_signature(&self, f: &FunctionDecl, owner: Option<&str>, is_actor: bool) -> String {
        if owner.is_none() && f.name == "main" {
            return "int main(int argc, char** argv)".to_string();
        }
        let ret = if f.is_async && owner.is_none() {
            format!("u_future_{}*", mangle_type(&f.return_type))
        } else {
            self.type_to_c(&f.return_type)
        };
        // Keep non-exported `u_fn_*` unmangled for WASM/C export compatibility (e.g. `wasm_exports.c`).
        let c_name = match owner {
            Some(o) if is_actor => format!("u_actor_{}__{}", o, f.name),
            Some(o) => format!("u_method_{}__{}", o, f.name),
            None => c_fn_symbol_name(f),
        };
        let mut params = Vec::new();
        if is_actor {
            let o = owner.unwrap();
            params.push(format!("u_actor_{}* self", o));
        }
        for p in &f.params {
            if is_actor && p.is_self {
                continue; // already added `u_actor_X* self`
            }
            if p.is_self {
                let o = owner.unwrap();
                let is_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
                if is_mut {
                    params.push(format!("u_type_{}* self", o));
                } else {
                    params.push(format!("const u_type_{}* self", o));
                }
            } else {
                params.push(self.param_to_c(&c_ident(&p.name), &p.ty));
            }
        }
        let pstr = if params.is_empty() {
            "void".to_string()
        } else {
            params.join(", ")
        };
        if owner.is_none() && f.is_export {
            format!("U_EXPORT {} {}({})", ret, c_name, pstr)
        } else if owner.is_none() && f.is_no_mangle {
            format!("{} {}({})", ret, c_name, pstr)
        } else {
            format!("static inline U_MAYBE_UNUSED {} {}({})", ret, c_name, pstr)
        }
    }

    fn emit_function(&mut self, f: &FunctionDecl, owner: Option<&str>, is_actor: bool) {
        if f.is_async && owner.is_none() {
            self.emit_async_function(f);
            return;
        }
        self.current_is_main = owner.is_none() && f.name == "main";
        self.current_fn_return = f.return_type.clone();
        self.last_emitted_line = 0;

        let sig = self.fn_signature(f, owner, is_actor);
        self.emit_line(&format!("{} {{", sig));
        self.indent += 1;

        if self.current_is_main {
            self.emit_line("u__argc = argc; u__argv = argv;");
            self.emit_line("#ifdef U_CHECK_LEAKS");
            self.emit_line("atexit(u__check_leaks_atexit);");
            self.emit_line("#endif");
        }
        if is_actor || f.params.iter().any(|p| p.is_self) {
            self.emit_line("(void)self;");
        }

        // Silence unused parameter warnings in generated C and declare drop flags for owned params
        self.push_decl_scope();
        for p in &f.params {
            if !p.is_self {
                self.bind_var_decl(&p.name, f.id);
                let cname = c_ident(&p.name);
                self.emit_line(&format!("(void){};", cname));
                if self.type_info.type_needs_drop(&p.ty) {
                    self.emit_drop_flag_decls(&p.name, &cname, &p.ty);
                }
            }
        }

        for stmt in &f.body {
            self.emit_stmt(stmt);
        }

        // Emit function-level block exit drops
        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(f.id, 0)).cloned() {
            self.emit_drops(&drops);
        }
        self.pop_decl_scope();

        if self.current_is_main && self.uses_actors {
            self.emit_line("u_actor_drain_and_shutdown();");
        }

        if self.current_is_main && f.return_type == Type::Void {
            self.emit_line("return 0;");
        }

        self.indent -= 1;
        self.emit_line("}\n");
        self.current_is_main = false;
    }

    fn emit_async_function(&mut self, f: &FunctionDecl) {
        if can_lower_async_state_machine(f) {
            self.emit_async_state_machine(f);
            return;
        }
        let inner_m = mangle_type(&f.return_type);
        let inner_ret_c = self.type_to_c(&f.return_type);
        let params_sig: Vec<String> = f
            .params
            .iter()
            .map(|p| self.param_to_c(&c_ident(&p.name), &p.ty))
            .collect();
        let pstr = if params_sig.is_empty() {
            "void".to_string()
        } else {
            params_sig.join(", ")
        };

        // 1. Synchronous worker body function returning `T`
        self.current_is_main = false;
        self.current_fn_return = f.return_type.clone();
        self.last_emitted_line = 0;
        self.emit_line(&format!(
            "static inline U_MAYBE_UNUSED {} u_async_body_{}({}) {{",
            inner_ret_c, f.name, pstr
        ));
        self.indent += 1;
        self.push_decl_scope();
        for p in &f.params {
            self.bind_var_decl(&p.name, f.id);
            let cname = c_ident(&p.name);
            self.emit_line(&format!("(void){};", cname));
            if self.type_info.type_needs_drop(&p.ty) {
                self.emit_drop_flag_decls(&p.name, &cname, &p.ty);
            }
        }
        for stmt in &f.body {
            self.emit_stmt(stmt);
        }
        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(f.id, 0)).cloned() {
            self.emit_drops(&drops);
        }
        self.pop_decl_scope();
        self.indent -= 1;
        self.emit_line("}");

        // 2. Argument bundle struct
        self.emit_line(&format!("typedef struct u_async_args_{} {{", f.name));
        self.indent += 1;
        self.emit_line(&format!("u_future_{}* fut;", inner_m));
        for p in &f.params {
            self.emit_line(&format!("{};", self.param_to_c(&c_ident(&p.name), &p.ty)));
        }
        self.indent -= 1;
        self.emit_line(&format!("}} u_async_args_{};", f.name));

        // 3. Thread-pool task entry trampoline
        self.emit_line(&format!(
            "static U_MAYBE_UNUSED void u_async_entry_{}(void* __raw) {{",
            f.name
        ));
        self.indent += 1;
        self.emit_line(&format!(
            "u_async_args_{0}* __a = (u_async_args_{0}*)__raw;",
            f.name
        ));
        self.emit_line(&format!("u_future_{}* __fut = __a->fut;", inner_m));
        let call_args: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("__a->{}", c_ident(&p.name)))
            .collect();
        if f.return_type == Type::Void {
            self.emit_line(&format!(
                "u_async_body_{}({});",
                f.name,
                call_args.join(", ")
            ));
        } else {
            self.emit_line(&format!(
                "__fut->result = u_async_body_{}({});",
                f.name,
                call_args.join(", ")
            ));
        }
        self.emit_line("u_dealloc(__a);");
        self.emit_line("u_async_complete_hdr(&__fut->hdr);");
        self.indent -= 1;
        self.emit_line("}");

        // 4. Async launcher `u_fn_<name>` submitting task to the pool and returning `u_future_<m>*`
        self.emit_line(&format!("{} {{", self.fn_signature(f, None, false)));
        self.indent += 1;
        self.emit_line(&format!(
            "u_future_{0}* __fut = (u_future_{0}*)u_alloc(sizeof(u_future_{0}));",
            inner_m
        ));
        self.emit_line(&format!("memset(__fut, 0, sizeof(u_future_{}));", inner_m));
        self.emit_line(&format!(
            "u_async_args_{0}* __args = (u_async_args_{0}*)u_alloc(sizeof(u_async_args_{0}));",
            f.name
        ));
        self.emit_line("__args->fut = __fut;");
        for p in &f.params {
            let cname = c_ident(&p.name);
            self.emit_line(&format!("__args->{0} = {0};", cname));
        }
        self.emit_line(&format!(
            "u_async_pool_submit(u_async_entry_{}, __args);",
            f.name
        ));
        self.emit_line("return __fut;");
        self.indent -= 1;
        self.emit_line("}\n");
    }

    fn emit_async_state_machine(&mut self, f: &FunctionDecl) {
        let inner_m = mangle_type(&f.return_type);

        // Collect all top-level persisted locals and all await points in post-order
        let mut top_locals: Vec<(NodeId, String, Type)> = Vec::new();
        let mut awaits: Vec<(NodeId, Type)> = Vec::new();
        for stmt in &f.body {
            let mut stmt_awaits: Vec<&Expression> = Vec::new();
            collect_stmt_awaits(stmt, &mut stmt_awaits);
            for aw in stmt_awaits {
                let inner_ty = if let ExprKind::Await(operand) = &aw.kind {
                    match self.type_info.expr_types.get(&operand.id) {
                        Some(Type::Future(inner)) => (**inner).clone(),
                        _ => self
                            .type_info
                            .expr_types
                            .get(&aw.id)
                            .cloned()
                            .unwrap_or(Type::Void),
                    }
                } else {
                    Type::Void
                };
                awaits.push((aw.id, inner_ty));
            }
            if let StmtKind::Let { name, .. } = &stmt.kind {
                if name != "_" {
                    let ty = self
                        .type_info
                        .var_types
                        .get(&stmt.id)
                        .cloned()
                        .unwrap_or(Type::I32);
                    top_locals.push((stmt.id, name.clone(), ty));
                }
            } else if let StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } = &stmt.kind
            {
                let elem_tys: Vec<Type> = match self
                    .type_info
                    .expr_types
                    .get(&value.id)
                    .or(ty.as_ref())
                {
                    Some(Type::Tuple(elems)) => elems.clone(),
                    _ => Vec::new(),
                };
                let mut tuple_locals = Vec::new();
                collect_tuple_pattern_locals(bindings, &elem_tys, &mut tuple_locals);
                for (name, ty) in tuple_locals {
                    top_locals.push((stmt.id, name, ty));
                }
            }
        }

        let num_states = awaits.len() + 1;
        self.emit_line(&format!(
            "/* stackless async state machine: {} states */",
            num_states
        ));

        // 1. Heap-allocated continuation state frame
        self.emit_line(&format!("typedef struct u_sm_{} {{", f.name));
        self.indent += 1;
        self.emit_line("int32_t __state;");
        self.emit_line(&format!("u_future_{}* __out_fut;", inner_m));
        for p in &f.params {
            let cname = c_ident(&p.name);
            self.emit_line(&format!("{};", self.param_to_c(&cname, &p.ty)));
            if self.type_info.type_needs_drop(&p.ty) {
                self.emit_line(&format!("bool __drop_{};", cname));
                if let Some(fields) = self.partial_moved_fields_for_decl(f.id, &p.name) {
                    for (field_key, _) in fields {
                        self.emit_line(&format!("bool __drop_{}_{};", cname, field_key));
                    }
                }
            }
        }
        for (decl_id, name, ty) in &top_locals {
            let cname = c_ident(name);
            self.emit_line(&format!("{};", self.param_to_c(&cname, ty)));
            if self.type_info.type_needs_drop(ty) {
                self.emit_line(&format!("bool __drop_{};", cname));
                if let Some(fields) = self.partial_moved_fields_for_decl(*decl_id, name) {
                    for (field_key, _) in fields {
                        self.emit_line(&format!("bool __drop_{}_{};", cname, field_key));
                    }
                }
            }
        }
        for (idx, (_, inner_ty)) in awaits.iter().enumerate() {
            let wm = mangle_type(inner_ty);
            self.emit_line(&format!("u_future_{}* __wait_{};", wm, idx));
            if *inner_ty != Type::Void {
                self.emit_line(&format!(
                    "{};",
                    self.param_to_c(&format!("__ares_{}", idx), inner_ty)
                ));
            }
        }
        self.indent -= 1;
        self.emit_line(&format!("}} u_sm_{};", f.name));

        // 2. Continuation-passing state machine poll function (zero OS thread blocking!)
        let mut frame_vars: HashSet<String> = HashSet::new();
        for p in &f.params {
            frame_vars.insert(p.name.clone());
        }
        for (_, name, _) in &top_locals {
            frame_vars.insert(name.clone());
        }

        let saved_is_main = self.current_is_main;
        let saved_fn_return = self.current_fn_return.clone();
        let saved_in_sm = self.current_in_sm;
        let saved_sm_vars = std::mem::replace(&mut self.current_sm_frame_vars, frame_vars);
        let saved_sm_awaits = std::mem::take(&mut self.current_sm_await_results);
        let saved_decl_scopes = std::mem::take(&mut self.current_decl_scopes);
        self.push_decl_scope();
        for p in &f.params {
            self.bind_var_decl(&p.name, f.id);
        }
        self.current_is_main = false;
        self.current_fn_return = f.return_type.clone();
        self.current_in_sm = true;
        self.last_emitted_line = 0;

        self.emit_line(&format!(
            "static U_MAYBE_UNUSED void u_sm_poll_{}(void* __raw) {{",
            f.name
        ));
        self.indent += 1;
        self.emit_line(&format!("u_sm_{0}* __sm = (u_sm_{0}*)__raw;", f.name));
        self.emit_line(&format!("u_future_{}* __out_fut = __sm->__out_fut;", inner_m));
        self.emit_line("for (;;) {");
        self.indent += 1;
        self.emit_line("switch (__sm->__state) {");
        self.emit_line("case 0: {");
        self.indent += 1;

        let mut cur_state: usize = 0;
        let mut next_await_idx: usize = 0;
        let mut ended_with_return = false;

        for stmt in &f.body {
            let mut stmt_awaits: Vec<&Expression> = Vec::new();
            collect_stmt_awaits(stmt, &mut stmt_awaits);
            for aw in stmt_awaits {
                let k = next_await_idx;
                next_await_idx += 1;
                let next_state = cur_state + 1;
                let inner_ty = awaits[k].1.clone();
                if let ExprKind::Await(operand) = &aw.kind {
                    let fut_code = self.emit_expr(operand);
                    self.flush_pre_stmts();
                    self.emit_line(&format!("__sm->__wait_{} = {};", k, fut_code));
                    self.emit_line(&format!(
                        "if (!__sm->__wait_{}) {{ fprintf(stderr, \"u async runtime: await on null future\\n\"); abort(); }}",
                        k
                    ));
                    self.emit_line(&format!("__sm->__state = {};", next_state));
                    self.emit_line(&format!(
                        "if (u_async_try_suspend(&__sm->__wait_{}->hdr, u_sm_poll_{}, __sm)) return;",
                        k, f.name
                    ));
                }
                self.indent -= 1;
                self.emit_line("} break;");
                self.emit_line(&format!("case {}: {{", next_state));
                self.indent += 1;
                cur_state = next_state;

                if inner_ty != Type::Void {
                    self.emit_line(&format!(
                        "__sm->__ares_{0} = __sm->__wait_{0}->result;",
                        k
                    ));
                    self.current_sm_await_results
                        .insert(aw.id, format!("__sm->__ares_{}", k));
                } else {
                    self.current_sm_await_results
                        .insert(aw.id, "((void)0)".to_string());
                }
                self.emit_line(&format!("u_dealloc(__sm->__wait_{});", k));
                self.emit_line(&format!("__sm->__wait_{} = NULL;", k));
            }

            self.emit_stmt(stmt);
            if matches!(stmt.kind, StmtKind::Return(_)) {
                ended_with_return = true;
            }
        }

        if !ended_with_return {
            if let Some(drops) = self.drop_plan.block_exit_drops.get(&(f.id, 0)).cloned() {
                self.emit_drops(&drops);
            }
            self.emit_line("u_dealloc(__sm);");
            self.emit_line("u_async_complete_hdr(&__out_fut->hdr);");
            self.emit_line("return;");
        }
        self.indent -= 1;
        self.emit_line("}");
        self.emit_line("default: abort();");
        self.emit_line("}");
        self.indent -= 1;
        self.emit_line("}");
        self.indent -= 1;
        self.emit_line("}");

        self.current_decl_scopes = saved_decl_scopes;
        self.current_is_main = saved_is_main;
        self.current_fn_return = saved_fn_return;
        self.current_in_sm = saved_in_sm;
        self.current_sm_frame_vars = saved_sm_vars;
        self.current_sm_await_results = saved_sm_awaits;

        // 3. Async launcher `u_fn_<name>` allocating the future + state frame and submitting poll
        self.emit_line(&format!("{} {{", self.fn_signature(f, None, false)));
        self.indent += 1;
        self.emit_line(&format!(
            "u_future_{0}* __fut = (u_future_{0}*)u_alloc(sizeof(u_future_{0}));",
            inner_m
        ));
        self.emit_line(&format!("memset(__fut, 0, sizeof(u_future_{}));", inner_m));
        self.emit_line(&format!(
            "u_sm_{0}* __sm = (u_sm_{0}*)u_alloc(sizeof(u_sm_{0}));",
            f.name
        ));
        self.emit_line(&format!("memset(__sm, 0, sizeof(u_sm_{}));", f.name));
        self.emit_line("__sm->__state = 0;");
        self.emit_line("__sm->__out_fut = __fut;");
        for p in &f.params {
            let cname = c_ident(&p.name);
            self.emit_line(&format!("__sm->{0} = {0};", cname));
            if self.type_info.type_needs_drop(&p.ty) {
                self.emit_sm_drop_flag_resets(&p.name, &cname);
            }
        }
        self.emit_line(&format!(
            "u_async_pool_submit(u_sm_poll_{}, __sm);",
            f.name
        ));
        self.emit_line("return __fut;");
        self.indent -= 1;
        self.emit_line("}\n");
    }

    // ==================== Statements ====================

    fn emit_stmt(&mut self, stmt: &Statement) {
        self.emit_line_directive(stmt.span.line);
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                let ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let rhs = self.emit_expr(value);
                self.flush_pre_stmts();
                if name == "_" {
                    let tmp = self.next_tmp("discard");
                    self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &ty), rhs));
                    self.emit_line(&format!("(void){};", tmp));
                    if self.type_info.type_needs_drop(&ty) {
                        let dcall = self.emit_drop_call(&format!("&{}", tmp), &ty);
                        self.emit_line(&dcall);
                    }
                } else {
                    self.bind_var_decl(name, stmt.id);
                    let cname = c_ident(name);
                    if self.current_sm_frame_vars.contains(name) {
                        self.emit_line(&format!("__sm->{} = {};", cname, rhs));
                        if self.type_info.type_needs_drop(&ty) {
                            self.emit_sm_drop_flag_resets(name, &cname);
                        }
                    } else {
                        self.emit_line(&format!("{} = {};", self.param_to_c(&cname, &ty), rhs));
                        self.emit_line(&format!("(void){};", cname));
                        if self.type_info.type_needs_drop(&ty) {
                            self.emit_drop_flag_decls(name, &cname, &ty);
                        }
                    }
                }
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                let tup_ty = self
                    .type_info
                    .expr_types
                    .get(&value.id)
                    .cloned()
                    .or_else(|| ty.clone())
                    .unwrap_or_else(|| Type::Tuple(vec![Type::I32; bindings.len()]));
                let elem_tys: Vec<Type> = match &tup_ty {
                    Type::Tuple(elems) => elems.clone(),
                    _ => ty
                        .as_ref()
                        .and_then(|t| match t {
                            Type::Tuple(elems) => Some(elems.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| vec![Type::I32; bindings.len()]),
                };
                let tmp = self.next_tmp("tup");
                let rhs = self.emit_expr(value);
                self.flush_pre_stmts();
                self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &tup_ty), rhs));
                self.emit_line(&format!("(void){};", tmp));
                self.emit_let_tuple_pattern(bindings, &elem_tys, &tmp, stmt.id);
            }
            StmtKind::Assign { target, value } => {
                if let Some((var_name, var_ty)) = self.drop_plan.overwrite_drops.get(&stmt.id).cloned()
                {
                    let cname = c_ident(&var_name);
                    let is_sm = self.current_sm_frame_vars.contains(&var_name);
                    let var_access = if is_sm {
                        format!("__sm->{}", cname)
                    } else {
                        cname.clone()
                    };
                    // Compute RHS first into a temp (handles `s = string_concat(&s, &other)` safely!)
                    let tmp = self.next_tmp("rhs");
                    let rhs = self.emit_expr(value);
                    self.flush_pre_stmts();
                    self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &var_ty), rhs));
                    for line in self.emit_var_drop_stmts(&var_name, &cname, &var_ty, false) {
                        self.emit_line(&line);
                    }
                    self.emit_line(&format!("{} = {};", var_access, tmp));
                    if is_sm {
                        self.emit_sm_drop_flag_resets(&var_name, &cname);
                    } else {
                        self.emit_drop_flag_resets(&var_name, &cname);
                    }
                } else if let ExprKind::Index {
                    target: vec_expr,
                    index,
                } = &target.kind
                {
                    let elem_ty = self
                        .type_info
                        .expr_types
                        .get(&target.id)
                        .cloned()
                        .unwrap_or(Type::I32);
                    let m = mangle_type(&elem_ty);
                    let v_code = self.emit_vec_ptr(vec_expr);
                    let i_code = self.emit_expr(index);
                    let rhs = self.emit_expr(value);
                    self.flush_pre_stmts();
                    if self.type_info.type_needs_drop(&elem_ty) {
                        let tmp = self.next_tmp("rhs");
                        let slot = self.next_tmp("slot");
                        self.emit_line("{");
                        self.indent += 1;
                        self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &elem_ty), rhs));
                        self.emit_line(&format!(
                            "{}* {} = u_vec_at_{}({}, {});",
                            self.type_to_c(&elem_ty),
                            slot,
                            m,
                            v_code,
                            i_code
                        ));
                        let dcall = self.emit_drop_call(&slot, &elem_ty);
                        self.emit_line(&dcall);
                        self.emit_line(&format!("*{} = {};", slot, tmp));
                        self.indent -= 1;
                        self.emit_line("}");
                    } else {
                        self.emit_line(&format!("(*u_vec_at_{}({}, {})) = {};", m, v_code, i_code, rhs));
                    }
                } else {
                    let target_ty = self.type_info.expr_types.get(&target.id).cloned();
                    let is_owned_place_overwrite = target_ty
                        .as_ref()
                        .map(|t| self.type_info.type_needs_drop(t))
                        .unwrap_or(false)
                        && match &target.kind {
                            ExprKind::Ident(var_name) => {
                                self.current_actor_state.contains(var_name)
                            }
                            ExprKind::FieldAccess { .. }
                            | ExprKind::TupleIndex { .. }
                            | ExprKind::Unary {
                                op: UnaryOp::Deref, ..
                            } => true,
                            _ => false,
                        };
                    let lhs = self.emit_lvalue(target);
                    let rhs = self.emit_expr(value);
                    self.flush_pre_stmts();
                    if is_owned_place_overwrite {
                        let ty = target_ty.unwrap();
                        let partial_field_flag = match &target.kind {
                            ExprKind::FieldAccess { receiver, field } => {
                                if let ExprKind::Ident(var_name) = &receiver.kind {
                                    self.partial_moved_fields_for_var(var_name)
                                        .filter(|fs| fs.iter().any(|(k, _)| k == field))
                                        .map(|_| self.field_drop_flag(var_name, field))
                                } else {
                                    None
                                }
                            }
                            ExprKind::TupleIndex { receiver, index } => {
                                if let ExprKind::Ident(var_name) = &receiver.kind {
                                    let idx_key = index.to_string();
                                    self.partial_moved_fields_for_var(var_name)
                                        .filter(|fs| fs.iter().any(|(k, _)| *k == idx_key))
                                        .map(|_| self.field_drop_flag(var_name, &idx_key))
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        let tmp = self.next_tmp("rhs");
                        let dcall = self.emit_drop_call(&format!("&({})", lhs), &ty);
                        self.emit_line("{");
                        self.indent += 1;
                        self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &ty), rhs));
                        if let Some(flag) = partial_field_flag {
                            self.emit_line(&format!("if ({}) {{ {} }}", flag, dcall));
                            self.emit_line(&format!("{} = {};", lhs, tmp));
                            self.emit_line(&format!("{} = true;", flag));
                        } else {
                            self.emit_line(&dcall);
                            self.emit_line(&format!("{} = {};", lhs, tmp));
                        }
                        self.indent -= 1;
                        self.emit_line("}");
                    } else {
                        self.emit_line(&format!("{} = {};", lhs, rhs));
                        // If re-initializing a moved owned variable, restore drop flag
                        if let ExprKind::Ident(var_name) = &target.kind {
                            if let Some(ty) = target_ty.as_ref() {
                                if self.type_info.type_needs_drop(ty)
                                    && !self.current_actor_state.contains(var_name)
                                {
                                    let cname = c_ident(var_name);
                                    if self.current_sm_frame_vars.contains(var_name) {
                                        self.emit_sm_drop_flag_resets(var_name, &cname);
                                    } else {
                                        self.emit_drop_flag_resets(var_name, &cname);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.emit_expr(condition);
                self.flush_pre_stmts();
                self.emit_line(&format!("if ({}) {{", strip_outer_parens(&cond)));
                self.indent += 1;
                self.push_decl_scope();
                for s in then_branch {
                    self.emit_stmt(s);
                }
                if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                    self.emit_drops(&drops);
                }
                self.pop_decl_scope();
                self.indent -= 1;
                if let Some(eb) = else_branch {
                    self.emit_line("} else {");
                    self.indent += 1;
                    self.push_decl_scope();
                    for s in eb {
                        self.emit_stmt(s);
                    }
                    if let Some(drops) =
                        self.drop_plan.block_exit_drops.get(&(stmt.id, 1)).cloned()
                    {
                        self.emit_drops(&drops);
                    }
                    self.pop_decl_scope();
                    self.indent -= 1;
                }
                self.emit_line("}");
            }
            StmtKind::Match { scrutinee, arms } => {
                let scr_ty = self
                    .type_info
                    .expr_types
                    .get(&scrutinee.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let has_guards = arms.iter().any(|a| a.guard.is_some());
                if crate::type_checker::is_literal_match_type(&scr_ty) {
                    let scr_val = self.emit_expr(scrutinee);
                    self.flush_pre_stmts();
                    let mtmp = self.next_tmp("match");
                    let drop_owned_scr = scr_ty == Type::OwnedStr;
                    self.emit_line("{");
                    self.indent += 1;
                    self.emit_line(&format!(
                        "{} = {};",
                        self.param_to_c(&mtmp, &scr_ty),
                        scr_val
                    ));
                    if has_guards {
                        self.emit_line(&format!("(void){};", mtmp));
                        let matched = self.next_tmp("matched");
                        self.emit_line(&format!("bool {} = false;", matched));
                        self.emit_line(&format!("(void){};", matched));
                        let mut emitted_unconditional = false;
                        for (idx, arm) in arms.iter().enumerate() {
                            if emitted_unconditional {
                                break;
                            }
                            if matches!(
                                arm.pattern,
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_)
                            ) {
                                continue;
                            }
                            let wrap_matched = idx > 0;
                            if wrap_matched {
                                self.emit_line(&format!("if (!{}) {{", matched));
                                self.indent += 1;
                            }
                            let has_pat_cond = match &arm.pattern {
                                MatchPattern::Literal(lit) => {
                                    let raw = emit_literal_match_cond_c(&mtmp, &scr_ty, lit);
                                    let cond = strip_outer_parens(&raw);
                                    self.emit_line(&format!("if ({}) {{", cond));
                                    self.indent += 1;
                                    true
                                }
                                _ => false,
                            };
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            if matches!(arm.pattern, MatchPattern::Ident(_)) {
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.emit_line(&line);
                                }
                            }
                            if let Some(guard) = &arm.guard {
                                let gval = self.emit_expr(guard);
                                self.flush_pre_stmts();
                                self.emit_line(&format!("if ({}) {{", strip_outer_parens(&gval)));
                                self.indent += 1;
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                                self.indent -= 1;
                                if !arm_drops.is_empty() {
                                    self.emit_line("} else {");
                                    self.indent += 1;
                                    self.emit_arm_pattern_drops(&arm_drops, &[]);
                                    self.indent -= 1;
                                }
                                self.emit_line("}");
                            } else {
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                                if matches!(
                                    arm.pattern,
                                    MatchPattern::Wildcard | MatchPattern::Ident(_)
                                ) {
                                    emitted_unconditional = true;
                                }
                            }
                            self.pop_decl_scope();
                            if has_pat_cond {
                                self.indent -= 1;
                                self.emit_line("}");
                            }
                            if wrap_matched {
                                self.indent -= 1;
                                self.emit_line("}");
                            }
                        }
                        if !emitted_unconditional && drop_owned_scr {
                            self.emit_line(&format!("if (!{}) {{", matched));
                            self.indent += 1;
                            self.emit_line(&format!("u_string_drop(&{});", mtmp));
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                        self.indent -= 1;
                        self.emit_line("}");
                        return;
                    }
                    let mut emitted_if = false;
                    let mut emitted_else = false;
                    for arm in arms {
                        if emitted_else {
                            break;
                        }
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                if emitted_if {
                                    self.emit_line("} else {");
                                } else {
                                    self.emit_line("{");
                                }
                                self.indent += 1;
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                if let Some(drops) =
                                    self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                                {
                                    self.emit_drops(&drops);
                                }
                                self.indent -= 1;
                                self.emit_line("}");
                                emitted_else = true;
                            }
                            MatchPattern::Ident(_) => {
                                if emitted_if {
                                    self.emit_line("} else {");
                                } else {
                                    self.emit_line("{");
                                }
                                self.indent += 1;
                                self.push_decl_scope();
                                let mut arm_drops = Vec::new();
                                let mut bind_lines = Vec::new();
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.emit_line(&line);
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                                self.pop_decl_scope();
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                self.indent -= 1;
                                self.emit_line("}");
                                emitted_else = true;
                            }
                            MatchPattern::Literal(lit) => {
                                let raw = emit_literal_match_cond_c(&mtmp, &scr_ty, lit);
                                let cond = strip_outer_parens(&raw);
                                if !emitted_if {
                                    self.emit_line(&format!("if ({}) {{", cond));
                                    emitted_if = true;
                                } else {
                                    self.emit_line(&format!("}} else if ({}) {{", cond));
                                }
                                self.indent += 1;
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                if let Some(drops) =
                                    self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                                {
                                    self.emit_drops(&drops);
                                }
                                self.indent -= 1;
                            }
                            MatchPattern::Variant { .. } | MatchPattern::Tuple(_) => {}
                        }
                    }
                    if emitted_if && !emitted_else {
                        if drop_owned_scr {
                            self.emit_line("} else {");
                            self.indent += 1;
                            self.emit_line(&format!("u_string_drop(&{});", mtmp));
                            self.indent -= 1;
                            self.emit_line("}");
                        } else {
                            self.emit_line("}");
                        }
                    }
                    self.indent -= 1;
                    self.emit_line("}");
                    return;
                }

                if matches!(scr_ty, Type::Tuple(_)) {
                    let scr_is_place = is_place_expr(scrutinee);
                    let scr_val = self.emit_expr(scrutinee);
                    self.flush_pre_stmts();
                    let mtmp = self.next_tmp("match");
                    let scr_moved = matches!(scrutinee.kind, ExprKind::Ident(_))
                        && self.drop_plan.moved_ident_exprs.contains_key(&scrutinee.id);
                    let drop_tuple_scr =
                        (!scr_is_place || scr_moved) && self.type_info.type_needs_drop(&scr_ty);
                    self.emit_line("{");
                    self.indent += 1;
                    self.emit_line(&format!(
                        "{} = {};",
                        self.param_to_c(&mtmp, &scr_ty),
                        scr_val
                    ));
                    self.emit_line(&format!("(void){};", mtmp));
                    if has_guards {
                        let matched = self.next_tmp("matched");
                        self.emit_line(&format!("bool {} = false;", matched));
                        self.emit_line(&format!("(void){};", matched));
                        let mut emitted_unconditional = false;
                        for (idx, arm) in arms.iter().enumerate() {
                            if emitted_unconditional {
                                break;
                            }
                            let wrap_matched = idx > 0;
                            if wrap_matched {
                                self.emit_line(&format!("if (!{}) {{", matched));
                                self.indent += 1;
                            }
                            let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                            let is_catch_all = cond == "true";
                            if !is_catch_all {
                                self.emit_line(&format!("if ({}) {{", cond));
                                self.indent += 1;
                            }
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            self.emit_match_pattern_bindings(
                                arm.id,
                                &arm.pattern,
                                &mtmp,
                                &scr_ty,
                                &mut arm_drops,
                                &mut bind_lines,
                            );
                            for line in bind_lines {
                                self.emit_line(&line);
                            }
                            if let Some(guard) = &arm.guard {
                                let gval = self.emit_expr(guard);
                                self.flush_pre_stmts();
                                self.emit_line(&format!("if ({}) {{", strip_outer_parens(&gval)));
                                self.indent += 1;
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_tuple_scr {
                                    let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                    self.emit_line(&dcall);
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                                self.indent -= 1;
                                if !arm_drops.is_empty() {
                                    self.emit_line("} else {");
                                    self.indent += 1;
                                    self.emit_arm_pattern_drops(&arm_drops, &[]);
                                    self.indent -= 1;
                                }
                                self.emit_line("}");
                            } else {
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_tuple_scr {
                                    let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                    self.emit_line(&dcall);
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                                if is_catch_all {
                                    emitted_unconditional = true;
                                }
                            }
                            self.pop_decl_scope();
                            if !is_catch_all {
                                self.indent -= 1;
                                self.emit_line("}");
                            }
                            if wrap_matched {
                                self.indent -= 1;
                                self.emit_line("}");
                            }
                        }
                        if !emitted_unconditional && drop_tuple_scr {
                            self.emit_line(&format!("if (!{}) {{", matched));
                            self.indent += 1;
                            let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                            self.emit_line(&dcall);
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                        self.indent -= 1;
                        self.emit_line("}");
                        return;
                    }
                    let mut emitted_if = false;
                    let mut emitted_else = false;
                    for arm in arms {
                        if emitted_else {
                            break;
                        }
                        let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                        let is_catch_all = cond == "true";
                        if is_catch_all {
                            if emitted_if {
                                self.emit_line("} else {");
                            } else {
                                self.emit_line("{");
                            }
                            emitted_else = true;
                        } else if !emitted_if {
                            self.emit_line(&format!("if ({}) {{", cond));
                            emitted_if = true;
                        } else {
                            self.emit_line(&format!("}} else if ({}) {{", cond));
                        }
                        self.indent += 1;
                        self.push_decl_scope();
                        let mut arm_drops = Vec::new();
                        let mut bind_lines = Vec::new();
                        self.emit_match_pattern_bindings(
                            arm.id,
                            &arm.pattern,
                            &mtmp,
                            &scr_ty,
                            &mut arm_drops,
                            &mut bind_lines,
                        );
                        for line in bind_lines {
                            self.emit_line(&line);
                        }
                        for s in &arm.body {
                            self.emit_stmt(s);
                        }
                        let block_drops = self
                            .drop_plan
                            .block_exit_drops
                            .get(&(arm.id, 0))
                            .cloned()
                            .unwrap_or_default();
                        if !block_drops.is_empty() {
                            self.emit_drops(&block_drops);
                        }
                        self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                        self.pop_decl_scope();
                        if is_catch_all {
                            self.indent -= 1;
                            self.emit_line("}");
                        } else {
                            self.indent -= 1;
                        }
                    }
                    if emitted_if && !emitted_else {
                        self.emit_line("}");
                    }
                    if drop_tuple_scr {
                        let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                        self.emit_line(&dcall);
                    }
                    self.indent -= 1;
                    self.emit_line("}");
                    return;
                }

                let (is_ref, enum_name) = match &scr_ty {
                    Type::Ref { inner, .. } => match inner.as_ref() {
                        Type::Named(n) => (true, n.clone()),
                        _ => (true, String::new()),
                    },
                    Type::Named(n) => (false, n.clone()),
                    _ => (false, String::new()),
                };
                let scr_val = self.emit_expr(scrutinee);
                self.flush_pre_stmts();
                let mtmp = self.next_tmp("match");
                self.emit_line("{");
                self.indent += 1;
                self.emit_line(&format!(
                    "{} = {};",
                    self.param_to_c(&mtmp, &scr_ty),
                    scr_val
                ));
                let tag_expr = if is_ref {
                    format!("{}->tag", mtmp)
                } else {
                    format!("{}.tag", mtmp)
                };
                let enum_needs_drop = self
                    .type_info
                    .enums
                    .get(&enum_name)
                    .map(|e| e.needs_drop)
                    .unwrap_or(false);
                if has_guards {
                    self.emit_line(&format!("(void){};", mtmp));
                    let matched = self.next_tmp("matched");
                    self.emit_line(&format!("bool {} = false;", matched));
                    self.emit_line(&format!("(void){};", matched));
                    let mut emitted_unconditional = false;
                    for (idx, arm) in arms.iter().enumerate() {
                        if emitted_unconditional {
                            break;
                        }
                        if matches!(
                            arm.pattern,
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_)
                        ) {
                            continue;
                        }
                        let wrap_matched = idx > 0;
                        if wrap_matched {
                            self.emit_line(&format!("if (!{}) {{", matched));
                            self.indent += 1;
                        }
                        self.push_decl_scope();
                        let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                        let mut arm_drops = Vec::new();
                        let mut has_tag_cond = false;
                        let mut needs_scr_drop_on_match = false;
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Ident(_) => {
                                let mut bind_lines = Vec::new();
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.emit_line(&line);
                                }
                                needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Variant { binding, .. } => {
                                let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                                self.emit_line(&format!("if ({} == {}) {{", tag_expr, tag));
                                self.indent += 1;
                                has_tag_cond = true;
                                if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info)
                                {
                                    if bname != "_" {
                                        self.bind_var_decl(bname, arm.id);
                                        let cb = c_ident(bname);
                                        if is_ref {
                                            self.emit_line(&format!(
                                                "{} = &({}->data.v{});",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            self.emit_line(&format!("(void){};", cb));
                                        } else {
                                            self.emit_line(&format!(
                                                "{} = {}.data.v{};",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            self.emit_line(&format!("(void){};", cb));
                                            if self.type_info.type_needs_drop(bty) {
                                                self.emit_drop_flag_decls(bname, &cb, bty);
                                            }
                                        }
                                    } else {
                                        needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                                    }
                                } else {
                                    needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                                }
                            }
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_) => {}
                        }
                        if let Some(guard) = &arm.guard {
                            let gval = self.emit_expr(guard);
                            self.flush_pre_stmts();
                            self.emit_line(&format!("if ({}) {{", strip_outer_parens(&gval)));
                            self.indent += 1;
                            self.emit_line(&format!("{} = true;", matched));
                            if needs_scr_drop_on_match {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                            for s in &arm.body {
                                self.emit_stmt(s);
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if !block_drops.is_empty() {
                                self.emit_drops(&block_drops);
                            }
                            self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                            self.indent -= 1;
                            if !arm_drops.is_empty() {
                                self.emit_line("} else {");
                                self.indent += 1;
                                self.emit_arm_pattern_drops(&arm_drops, &[]);
                                self.indent -= 1;
                            }
                            self.emit_line("}");
                        } else {
                            self.emit_line(&format!("{} = true;", matched));
                            if needs_scr_drop_on_match {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                            for s in &arm.body {
                                self.emit_stmt(s);
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if !block_drops.is_empty() {
                                self.emit_drops(&block_drops);
                            }
                            self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                            if matches!(
                                arm.pattern,
                                MatchPattern::Wildcard | MatchPattern::Ident(_)
                            ) {
                                emitted_unconditional = true;
                            }
                        }
                        self.pop_decl_scope();
                        if has_tag_cond {
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                        if wrap_matched {
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                    }
                    if !emitted_unconditional {
                        self.emit_line(&format!("if (!{}) {{", matched));
                        self.indent += 1;
                        if !is_ref && enum_needs_drop {
                            self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                        }
                        self.emit_line("abort();");
                        self.indent -= 1;
                        self.emit_line("}");
                    }
                    self.indent -= 1;
                    self.emit_line("}");
                    return;
                }
                self.emit_line(&format!("switch ({}) {{", tag_expr));
                self.indent += 1;

                let has_wildcard = arms
                    .iter()
                    .any(|a| matches!(a.pattern, MatchPattern::Wildcard | MatchPattern::Ident(_)));
                for arm in arms {
                    self.push_decl_scope();
                    let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                    match &arm.pattern {
                        MatchPattern::Wildcard => {
                            self.emit_line("default: {");
                            self.indent += 1;
                            if !is_ref && enum_needs_drop {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Ident(_) => {
                            self.emit_line("default: {");
                            self.indent += 1;
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            self.emit_match_pattern_bindings(
                                arm.id,
                                &arm.pattern,
                                &mtmp,
                                &scr_ty,
                                &mut arm_drops,
                                &mut bind_lines,
                            );
                            for line in bind_lines {
                                self.emit_line(&line);
                            }
                            if !is_ref && enum_needs_drop {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Variant { binding, .. } => {
                            let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                            self.emit_line(&format!("case {}: {{", tag));
                            self.indent += 1;
                            if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info) {
                                if bname != "_" {
                                    self.bind_var_decl(bname, arm.id);
                                    let cb = c_ident(bname);
                                    if is_ref {
                                        self.emit_line(&format!(
                                            "{} = &({}->data.v{});",
                                            self.param_to_c(&cb, bty),
                                            mtmp,
                                            tag
                                        ));
                                        self.emit_line(&format!("(void){};", cb));
                                    } else {
                                        self.emit_line(&format!(
                                            "{} = {}.data.v{};",
                                            self.param_to_c(&cb, bty),
                                            mtmp,
                                            tag
                                        ));
                                        self.emit_line(&format!("(void){};", cb));
                                        if self.type_info.type_needs_drop(bty) {
                                            self.emit_drop_flag_decls(bname, &cb, bty);
                                        }
                                    }
                                } else if !is_ref && enum_needs_drop {
                                    self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                                }
                            } else if !is_ref && enum_needs_drop {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Literal(_) | MatchPattern::Tuple(_) => {}
                    }

                    for s in &arm.body {
                        self.emit_stmt(s);
                    }
                    if let Some(drops) = self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                    {
                        self.emit_drops(&drops);
                    }
                    self.pop_decl_scope();
                    self.indent -= 1;
                    self.emit_line("} break;");
                }
                if !has_wildcard {
                    self.emit_line("default: abort();");
                }

                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}");
            }
            StmtKind::While { condition, body } => {
                let cond = self.emit_expr(condition);
                if self.pre_stmts.is_empty() {
                    self.emit_line(&format!("while ({}) {{", strip_outer_parens(&cond)));
                    self.indent += 1;
                } else {
                    self.emit_line("while (true) {");
                    self.indent += 1;
                    self.flush_pre_stmts();
                    self.emit_line(&format!("if (!({})) break;", strip_outer_parens(&cond)));
                }
                self.push_decl_scope();
                for s in body {
                    self.emit_stmt(s);
                }
                if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                    self.emit_drops(&drops);
                }
                self.pop_decl_scope();
                self.indent -= 1;
                self.emit_line("}");
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                let iter_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let cty = self.type_to_c(&iter_ty);
                let s_expr = self.emit_expr(start);
                let e_expr = self.emit_expr(end);
                self.flush_pre_stmts();
                let end_tmp = self.next_tmp("end");
                self.emit_line("{");
                self.indent += 1;
                self.emit_line(&format!("{} {} = {};", cty, end_tmp, e_expr));
                self.emit_line(&format!(
                    "for ({0} {1} = {2}; {1} < {3}; {1}++) {{",
                    cty, variable, s_expr, end_tmp
                ));
                self.indent += 1;
                self.push_decl_scope();
                self.bind_var_decl(variable, stmt.id);
                for s in body {
                    self.emit_stmt(s);
                }
                if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                    self.emit_drops(&drops);
                }
                self.pop_decl_scope();
                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}");
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                let iter_ty = self
                    .type_info
                    .expr_types
                    .get(&iterable.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let item_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let cvar = c_ident(variable);

                match &iter_ty {
                    Type::I8
                    | Type::I16
                    | Type::I32
                    | Type::I64
                    | Type::U8
                    | Type::U16
                    | Type::U32
                    | Type::U64
                    | Type::USize => {
                        let cty = self.type_to_c(&iter_ty);
                        let e_expr = self.emit_expr(iterable);
                        self.flush_pre_stmts();
                        let end_tmp = self.next_tmp("end");
                        self.emit_line("{");
                        self.indent += 1;
                        self.emit_line(&format!("{} {} = {};", cty, end_tmp, e_expr));
                        self.emit_line(&format!(
                            "for ({0} {1} = 0; {1} < {2}; {1}++) {{",
                            cty, cvar, end_tmp
                        ));
                        self.indent += 1;
                        self.emit_line(&format!("(void){};", cvar));
                        self.push_decl_scope();
                        self.bind_var_decl(variable, stmt.id);
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                            self.emit_drops(&drops);
                        }
                        self.pop_decl_scope();
                        self.indent -= 1;
                        self.emit_line("}");
                        self.indent -= 1;
                        self.emit_line("}");
                    }
                    Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Vec(_)) => {
                        let it_code = self.emit_expr(iterable);
                        self.flush_pre_stmts();
                        let it_tmp = self.next_tmp("iter");
                        let idx_tmp = self.next_tmp("idx");
                        self.emit_line("{");
                        self.indent += 1;
                        self.emit_line(&format!(
                            "{} = {};",
                            self.param_to_c(&it_tmp, &iter_ty),
                            it_code
                        ));
                        self.emit_line(&format!(
                            "for (size_t {0} = 0; {0} < {1}->len; {0}++) {{",
                            idx_tmp, it_tmp
                        ));
                        self.indent += 1;
                        self.emit_line(&format!(
                            "{} = &({}->data[{}]);",
                            self.param_to_c(&cvar, &item_ty),
                            it_tmp,
                            idx_tmp
                        ));
                        self.emit_line(&format!("(void){};", cvar));
                        self.push_decl_scope();
                        self.bind_var_decl(variable, stmt.id);
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                            self.emit_drops(&drops);
                        }
                        self.pop_decl_scope();
                        self.indent -= 1;
                        self.emit_line("}");
                        self.indent -= 1;
                        self.emit_line("}");
                    }
                    Type::Vec(_) => {
                        let is_place = is_place_expr(iterable);
                        let it_code = self.emit_expr(iterable);
                        self.flush_pre_stmts();
                        let it_tmp = self.next_tmp("iter");
                        let idx_tmp = self.next_tmp("idx");
                        self.emit_line("{");
                        self.indent += 1;
                        if is_place {
                            self.emit_line(&format!(
                                "{} const* {} = &({});",
                                self.type_to_c(&iter_ty),
                                it_tmp,
                                it_code
                            ));
                            self.emit_line(&format!(
                                "for (size_t {0} = 0; {0} < {1}->len; {0}++) {{",
                                idx_tmp, it_tmp
                            ));
                            self.indent += 1;
                            self.emit_line(&format!(
                                "{} = {}->data[{}];",
                                self.param_to_c(&cvar, &item_ty),
                                it_tmp,
                                idx_tmp
                            ));
                        } else {
                            self.emit_line(&format!(
                                "{} = {};",
                                self.param_to_c(&it_tmp, &iter_ty),
                                it_code
                            ));
                            self.emit_line(&format!(
                                "for (size_t {0} = 0; {0} < {1}.len; {0}++) {{",
                                idx_tmp, it_tmp
                            ));
                            self.indent += 1;
                            self.emit_line(&format!(
                                "{} = {}.data[{}];",
                                self.param_to_c(&cvar, &item_ty),
                                it_tmp,
                                idx_tmp
                            ));
                        }
                        self.emit_line(&format!("(void){};", cvar));
                        self.push_decl_scope();
                        self.bind_var_decl(variable, stmt.id);
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                            self.emit_drops(&drops);
                        }
                        self.pop_decl_scope();
                        self.indent -= 1;
                        self.emit_line("}");
                        if !is_place {
                            let dcall = self.emit_drop_call(&format!("&{}", it_tmp), &iter_ty);
                            self.emit_line(&dcall);
                        }
                        self.indent -= 1;
                        self.emit_line("}");
                    }
                    _ => {}
                }
            }
            StmtKind::Return(opt_expr) => {
                let early_drops = self
                    .drop_plan
                    .early_exit_drops
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or_default();
                if self.current_in_sm {
                    match opt_expr {
                        None => {
                            self.emit_drops(&early_drops);
                            self.emit_line("u_dealloc(__sm);");
                            self.emit_line("u_async_complete_hdr(&__out_fut->hdr);");
                            self.emit_line("return;");
                        }
                        Some(expr) => {
                            let val = self.emit_expr(expr);
                            self.flush_pre_stmts();
                            self.emit_line(&format!("__out_fut->result = {};", val));
                            self.emit_drops(&early_drops);
                            self.emit_line("u_dealloc(__sm);");
                            self.emit_line("u_async_complete_hdr(&__out_fut->hdr);");
                            self.emit_line("return;");
                        }
                    }
                    return;
                }
                match opt_expr {
                    None => {
                        self.emit_drops(&early_drops);
                        if self.current_is_main {
                            if self.uses_actors {
                                self.emit_line("u_actor_drain_and_shutdown();");
                            }
                            self.emit_line("return 0;");
                        } else {
                            self.emit_line("return;");
                        }
                    }
                    Some(expr) => {
                        let ret_ty = if self.current_is_main && self.current_fn_return == Type::Void
                        {
                            Type::I32
                        } else {
                            self.current_fn_return.clone()
                        };
                        let val = self.emit_expr(expr);
                        self.flush_pre_stmts();
                        let need_shutdown = self.current_is_main && self.uses_actors;
                        if early_drops.is_empty() && !need_shutdown {
                            self.emit_line(&format!("return {};", val));
                        } else {
                            let tmp = self.next_tmp("ret");
                            self.emit_line("{");
                            self.indent += 1;
                            self.emit_line(&format!(
                                "{} = {};",
                                self.param_to_c(&tmp, &ret_ty),
                                val
                            ));
                            self.emit_drops(&early_drops);
                            if need_shutdown {
                                self.emit_line("u_actor_drain_and_shutdown();");
                            }
                            self.emit_line(&format!("return {};", tmp));
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                    }
                }
            }
            StmtKind::Break => {
                if let Some(drops) = self.drop_plan.early_exit_drops.get(&stmt.id).cloned() {
                    self.emit_drops(&drops);
                }
                self.emit_line("break;");
            }
            StmtKind::Continue => {
                if let Some(drops) = self.drop_plan.early_exit_drops.get(&stmt.id).cloned() {
                    self.emit_drops(&drops);
                }
                self.emit_line("continue;");
            }
            StmtKind::Unsafe(body) => {
                self.emit_line("{");
                self.indent += 1;
                self.push_decl_scope();
                for s in body {
                    self.emit_stmt(s);
                }
                if let Some(drops) = self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned() {
                    self.emit_drops(&drops);
                }
                self.pop_decl_scope();
                self.indent -= 1;
                self.emit_line("}");
            }
            StmtKind::Expr(expr) => {
                // Handle built-in `drop(x)` and `print(rvalue_owned)` cleanly without leaking temporaries!
                if let ExprKind::Call { callee, args, .. } = &expr.kind {
                    if callee == "drop" && args.len() == 1 {
                        let arg_ty = self
                            .type_info
                            .expr_types
                            .get(&args[0].id)
                            .cloned()
                            .unwrap_or(Type::I32);
                        let val = self.emit_expr(&args[0]);
                        self.flush_pre_stmts();
                        if self.type_info.type_needs_drop(&arg_ty) {
                            let tmp = self.next_tmp("drop");
                            let dcall = self.emit_drop_call(&format!("&{}", tmp), &arg_ty);
                            self.emit_line("{");
                            self.indent += 1;
                            self.emit_line(&format!(
                                "{} = {};",
                                self.param_to_c(&tmp, &arg_ty),
                                val
                            ));
                            self.emit_line(&dcall);
                            self.indent -= 1;
                            self.emit_line("}");
                        } else {
                            self.emit_line(&format!("(void)({});", val));
                        }
                        return;
                    }
                    if (callee == "print" || callee == "print_str") && args.len() == 1 {
                        let arg_ty = self
                            .type_info
                            .expr_types
                            .get(&args[0].id)
                            .cloned()
                            .unwrap_or(Type::I32);
                        if arg_ty == Type::OwnedStr && !is_place_expr(&args[0]) {
                            // Owned temporary rvalue String passed to print(): bind, print, and immediately drop!
                            let tmp = self.next_tmp("pstr");
                            let val = self.emit_expr(&args[0]);
                            self.flush_pre_stmts();
                            self.emit_line("{");
                            self.indent += 1;
                            self.emit_line(&format!("u_string_t {} = {};", tmp, val));
                            self.emit_line(&format!("u_print_string(&{});", tmp));
                            self.emit_line(&format!("u_string_drop(&{});", tmp));
                            self.indent -= 1;
                            self.emit_line("}");
                            return;
                        }
                    }
                }

                let expr_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Void);
                let code = self.emit_expr(expr);
                self.flush_pre_stmts();
                if self.type_info.type_needs_drop(&expr_ty) {
                    // Unused owned rvalue statement: drop immediately so it doesn't leak!
                    let tmp = self.next_tmp("unused");
                    let dcall = self.emit_drop_call(&format!("&{}", tmp), &expr_ty);
                    self.emit_line("{");
                    self.indent += 1;
                    self.emit_line(&format!(
                        "{} = {};",
                        self.param_to_c(&tmp, &expr_ty),
                        code
                    ));
                    self.emit_line(&dcall);
                    self.indent -= 1;
                    self.emit_line("}");
                } else {
                    self.emit_line(&format!("{};", code));
                }
            }
        }
    }

    fn push_decl_scope(&mut self) {
        self.current_decl_scopes.push(HashMap::new());
    }

    fn pop_decl_scope(&mut self) {
        self.current_decl_scopes.pop();
    }

    fn bind_var_decl(&mut self, name: &str, decl_id: NodeId) {
        if name == "_" {
            return;
        }
        if let Some(scope) = self.current_decl_scopes.last_mut() {
            scope.insert(name.to_string(), decl_id);
        }
    }

    fn lookup_var_decl_id(&self, name: &str) -> Option<NodeId> {
        for scope in self.current_decl_scopes.iter().rev() {
            if let Some(&id) = scope.get(name) {
                return Some(id);
            }
        }
        None
    }

    fn partial_moved_fields_for_decl(
        &self,
        decl_id: NodeId,
        var_name: &str,
    ) -> Option<&'a [(String, Type)]> {
        self.drop_plan
            .partial_moved_vars_by_decl
            .get(&(decl_id, var_name.to_string()))
            .map(Vec::as_slice)
    }

    fn partial_moved_fields_for_var(&self, var_name: &str) -> Option<&'a [(String, Type)]> {
        let decl_id = self.lookup_var_decl_id(var_name)?;
        self.partial_moved_fields_for_decl(decl_id, var_name)
    }

    fn field_drop_flag(&self, var_name: &str, field_key: &str) -> String {
        let cname = c_ident(var_name);
        if self.current_sm_frame_vars.contains(var_name) {
            format!("__sm->__drop_{}_{}", cname, field_key)
        } else {
            format!("__drop_{}_{}", cname, field_key)
        }
    }

    fn emit_drop_flag_decls(&mut self, var_name: &str, cname: &str, ty: &Type) {
        if self.type_info.type_needs_drop(ty) {
            self.emit_line(&format!("bool __drop_{0} = true; (void)__drop_{0};", cname));
            if let Some(fields) = self.partial_moved_fields_for_var(var_name) {
                let fields: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
                for field_key in fields {
                    let flag = format!("__drop_{}_{}", cname, field_key);
                    self.emit_line(&format!("bool {0} = true; (void){0};", flag));
                }
            }
        }
    }

    fn emit_drop_flag_resets(&mut self, var_name: &str, cname: &str) {
        self.emit_line(&format!("__drop_{} = true;", cname));
        if let Some(fields) = self.partial_moved_fields_for_var(var_name) {
            let fields: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
            for field_key in fields {
                self.emit_line(&format!("__drop_{}_{} = true;", cname, field_key));
            }
        }
    }

    fn emit_sm_drop_flag_resets(&mut self, var_name: &str, cname: &str) {
        self.emit_line(&format!("__sm->__drop_{} = true;", cname));
        if let Some(fields) = self.partial_moved_fields_for_var(var_name) {
            let fields: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
            for field_key in fields {
                self.emit_line(&format!("__sm->__drop_{}_{} = true;", cname, field_key));
            }
        }
    }

    fn emit_var_drop_stmts(
        &self,
        var_name: &str,
        cname: &str,
        ty: &Type,
        reset_flag: bool,
    ) -> Vec<String> {
        // Wildcard bindings (`let _ = ...;`) are dropped immediately at the statement site
        // rather than bound to a named C variable or drop flag.
        if var_name == "_" {
            return Vec::new();
        }
        let is_sm = self.current_sm_frame_vars.contains(var_name);
        let var_access = if is_sm {
            format!("__sm->{}", cname)
        } else {
            cname.to_string()
        };
        if let Some(fields) = self.partial_moved_fields_for_var(var_name) {
            let is_tuple = matches!(ty, Type::Tuple(_));
            let mut stmts = Vec::with_capacity(fields.len());
            for (field_key, field_ty) in fields {
                let flag = if is_sm {
                    format!("__sm->__drop_{}_{}", cname, field_key)
                } else {
                    format!("__drop_{}_{}", cname, field_key)
                };
                let accessor = if is_tuple {
                    format!("&{}.f{}", var_access, field_key)
                } else {
                    format!("&{}.{}", var_access, c_ident(field_key))
                };
                let dcall = self.emit_drop_call(&accessor, field_ty);
                if reset_flag {
                    stmts.push(format!("if ({0}) {{ {1} {0} = false; }}", flag, dcall));
                } else {
                    stmts.push(format!("if ({}) {{ {} }}", flag, dcall));
                }
            }
            stmts
        } else {
            let flag = if is_sm {
                format!("__sm->__drop_{}", cname)
            } else {
                format!("__drop_{}", cname)
            };
            let dcall = self.emit_drop_call(&format!("&{}", var_access), ty);
            if reset_flag {
                vec![format!("if ({0}) {{ {1} {0} = false; }}", flag, dcall)]
            } else {
                vec![format!("if ({}) {{ {} }}", flag, dcall)]
            }
        }
    }

    fn emit_drops(&mut self, drops: &[(String, Type)]) {
        for (var_name, ty) in drops {
            if self.type_info.type_needs_drop(ty) && !self.current_actor_state.contains(var_name) {
                let cname = c_ident(var_name);
                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                    self.emit_line(&line);
                }
            }
        }
    }

    fn flush_pre_stmts(&mut self) {
        if self.pre_stmts.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut self.pre_stmts);
        for line in lines {
            self.emit_line(&line);
        }
    }

    // ==================== Expressions ====================

    fn emit_lvalue(&mut self, expr: &Expression) -> String {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if self.current_actor_state.contains(name) {
                    format!("self->{}", name)
                } else if self.current_sm_frame_vars.contains(name) {
                    format!("__sm->{}", c_ident(name))
                } else {
                    c_ident(name)
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => format!("(*({}))", self.emit_expr(operand)),
            ExprKind::FieldAccess { receiver, field } => {
                let r = self.emit_expr(receiver);
                let recv_ty = self.type_info.expr_types.get(&receiver.id);
                let is_ptr = matches!(
                    recv_ty,
                    Some(Type::Ref { .. } | Type::Box(_) | Type::ActorRef(_))
                ) || matches!(receiver.kind, ExprKind::SelfValue);
                let access = if is_ptr {
                    format!("({})->{}", r, field)
                } else {
                    format!("({}).{}", r, field)
                };
                if let Some((var_name, field_key)) =
                    self.drop_plan.moved_field_exprs.get(&expr.id)
                {
                    let flag = self.field_drop_flag(var_name, field_key);
                    return format!("({} = false, {})", flag, access);
                }
                access
            }
            ExprKind::TupleIndex { receiver, index } => {
                let r = self.emit_expr(receiver);
                let recv_ty = self.type_info.expr_types.get(&receiver.id);
                let is_ptr = matches!(
                    recv_ty,
                    Some(Type::Ref { .. } | Type::Box(_) | Type::ActorRef(_))
                ) || matches!(receiver.kind, ExprKind::SelfValue);
                let access = if is_ptr {
                    format!("({})->f{}", r, index)
                } else {
                    format!("({}).f{}", r, index)
                };
                if let Some((var_name, field_key)) =
                    self.drop_plan.moved_field_exprs.get(&expr.id)
                {
                    let flag = self.field_drop_flag(var_name, field_key);
                    return format!("({} = false, {})", flag, access);
                }
                access
            }
            ExprKind::Index { target, index } => {
                let elem_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let m = mangle_type(&elem_ty);
                let vptr = self.emit_vec_ptr(target);
                let idx = self.emit_expr(index);
                format!("(*u_vec_at_{}({}, {}))", m, vptr, idx)
            }
            _ => self.emit_expr(expr),
        }
    }

    fn emit_expr(&mut self, expr: &Expression) -> String {
        let raw = match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                Literal::Int(n) => match self.type_info.expr_types.get(&expr.id) {
                    Some(Type::I64) => format!("{}LL", n),
                    Some(Type::U32) => {
                        if *n >= 0 && *n <= u32::MAX as i64 {
                            format!("{}u", n)
                        } else {
                            format!("((uint32_t)({}LL))", n)
                        }
                    }
                    Some(Type::U64) => {
                        if *n >= 0 {
                            format!("UINT64_C({})", n)
                        } else if *n == i64::MIN {
                            "((uint64_t)(-9223372036854775807LL - 1LL))".to_string()
                        } else {
                            format!("((uint64_t)({}LL))", n)
                        }
                    }
                    Some(Type::USize) => {
                        if *n >= 0 {
                            format!("((size_t){}ULL)", n)
                        } else {
                            format!("((size_t)({}LL))", n)
                        }
                    }
                    _ => format!("{}", n),
                },
                Literal::Float(f) => {
                    let s = format!("{}", f);
                    let base = if s.contains('.') || s.contains('e') || s.contains('E') {
                        s
                    } else {
                        format!("{}.0", s)
                    };
                    if matches!(self.type_info.expr_types.get(&expr.id), Some(Type::F32)) {
                        format!("{}f", base)
                    } else {
                        base
                    }
                }
                Literal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
                Literal::Char(c) => format!("UINT32_C({})", *c as u32),
                Literal::Str(s) => format!("\"{}\"", escape_c_string(s)),
                Literal::Null => "NULL".to_string(),
            },
            ExprKind::FormatString { parts } => {
                let sb = self.next_tmp("fbuf");
                let acc = self.next_tmp("fstr");
                self.pre_stmts.push(format!("u_strbuf_t {};", sb));
                self.pre_stmts.push(format!("u_strbuf_init(&{});", sb));
                for part in parts {
                    match part {
                        FormatPart::Literal(s) => {
                            if !s.is_empty() {
                                self.pre_stmts.push(format!(
                                    "u_strbuf_append_bytes(&{}, \"{}\", {}u);",
                                    sb,
                                    escape_c_string(s),
                                    s.len()
                                ));
                            }
                        }
                        FormatPart::Expr(e) => {
                            let ty = self
                                .type_info
                                .expr_types
                                .get(&e.id)
                                .cloned()
                                .unwrap_or(Type::I32);
                            let val = self.emit_expr(e);
                            self.emit_format_expr_into_buf(&val, &ty, &sb, is_place_expr(e));
                        }
                    }
                }
                self.pre_stmts
                    .push(format!("u_string_t {} = u_strbuf_finish(&{});", acc, sb));
                acc
            }
            ExprKind::SelfValue => "self".to_string(),
            ExprKind::Ident(name) => {
                if let Some(fn_name) = self.type_info.fn_value_idents.get(&expr.id) {
                    let expr_ty = self
                        .type_info
                        .expr_types
                        .get(&expr.id)
                        .cloned()
                        .unwrap_or(Type::Function {
                            params: Vec::new(),
                            ret: Box::new(Type::Void),
                        });
                    return format!(
                        "((u_fn_{}){{ .call = u_tramp_{}, .env = {{0}} }})",
                        mangle_type(&expr_ty),
                        fn_name
                    );
                }
                if self.current_actor_state.contains(name) {
                    return format!("self->{}", name);
                }
                let cname = c_ident(name);
                let is_sm_var = self.current_sm_frame_vars.contains(name);
                if let Some(moved_var) = self.drop_plan.moved_ident_exprs.get(&expr.id) {
                    let ty = self.type_info.expr_types.get(&expr.id);
                    if ty.map(|t| self.type_info.type_needs_drop(t)).unwrap_or(false) {
                        let cmoved = c_ident(moved_var);
                        if self.current_sm_frame_vars.contains(moved_var) {
                            return format!("(__sm->__drop_{0} = false, __sm->{0})", cmoved);
                        }
                        return format!("(__drop_{0} = false, {0})", cmoved);
                    }
                }
                if is_sm_var {
                    format!("__sm->{}", cname)
                } else {
                    cname
                }
            }
            ExprKind::StructInit { name, fields, .. } => {
                if fields.is_empty() {
                    format!("(u_type_{}){{ ._empty = 0 }}", name)
                } else {
                    let parts: Vec<String> = fields
                        .iter()
                        .map(|(k, v)| format!(".{} = {}", c_ident(k), self.emit_expr(v)))
                        .collect();
                    format!("(u_type_{}){{ {} }}", name, parts.join(", "))
                }
            }
            ExprKind::EnumInit {
                enum_name,
                variant_name,
                payload,
                ..
            } => match payload {
                Some(p) => format!(
                    "u_make_{}__{}({})",
                    enum_name,
                    variant_name,
                    self.emit_expr(p)
                ),
                None => format!("u_make_{}__{}()", enum_name, variant_name),
            },
            ExprKind::Binary { left, op, right } => {
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let l = self.emit_expr(left);
                    let saved = std::mem::take(&mut self.pre_stmts);
                    let r = self.emit_expr(right);
                    let rhs_pre = std::mem::replace(&mut self.pre_stmts, saved);
                    if rhs_pre.is_empty() {
                        format!("({} {} {})", l, op, r)
                    } else {
                        let tmp = self.next_tmp("sc");
                        self.pre_stmts.push(format!("bool {} = ({});", tmp, l));
                        if *op == BinaryOp::And {
                            self.pre_stmts.push(format!("if ({}) {{", tmp));
                        } else {
                            self.pre_stmts.push(format!("if (!{}) {{", tmp));
                        }
                        for line in rhs_pre {
                            self.pre_stmts.push(format!("    {}", line));
                        }
                        self.pre_stmts.push(format!("    {} = ({});", tmp, r));
                        self.pre_stmts.push("}".to_string());
                        tmp
                    }
                } else {
                    let need_hoist =
                        expr_may_have_side_effects(left) || expr_may_have_side_effects(right);
                    let (l, r) = if need_hoist {
                        let l_val = self.emit_expr_hoisted(left, "lhs");
                        let r_val = self.emit_expr_hoisted(right, "rhs");
                        (l_val, r_val)
                    } else {
                        (self.emit_expr(left), self.emit_expr(right))
                    };
                    let res_ty = self.type_info.expr_types.get(&expr.id);
                    let signed_suffix = match res_ty {
                        Some(Type::I8) => Some("i8"),
                        Some(Type::I16) => Some("i16"),
                        Some(Type::I32) => Some("i32"),
                        Some(Type::I64) => Some("i64"),
                        _ => None,
                    };
                    match (op, signed_suffix) {
                        (BinaryOp::Add, Some(sfx)) => format!("u_wrap_add_{}({}, {})", sfx, l, r),
                        (BinaryOp::Sub, Some(sfx)) => format!("u_wrap_sub_{}({}, {})", sfx, l, r),
                        (BinaryOp::Mul, Some(sfx)) => format!("u_wrap_mul_{}({}, {})", sfx, l, r),
                        (BinaryOp::Shl, Some(sfx)) => {
                            format!("u_shl_{}({}, (uint32_t)({}))", sfx, l, r)
                        }
                        (BinaryOp::Shr, Some(sfx)) => {
                            format!("u_shr_{}({}, (uint32_t)({}))", sfx, l, r)
                        }
                        _ => format!("({} {} {})", l, op, r),
                    }
                }
            }
            ExprKind::Unary { op, operand } => {
                let o = self.emit_expr(operand);
                match op {
                    UnaryOp::Neg => match self.type_info.expr_types.get(&expr.id) {
                        Some(Type::I8) => format!("u_wrap_neg_i8({})", o),
                        Some(Type::I16) => format!("u_wrap_neg_i16({})", o),
                        Some(Type::I32) => format!("u_wrap_neg_i32({})", o),
                        Some(Type::I64) => format!("u_wrap_neg_i64({})", o),
                        _ => format!("(-({}))", o),
                    },
                    UnaryOp::Not => format!("(!({}))", o),
                    UnaryOp::BitNot => format!("(~({}))", o),
                    UnaryOp::Deref => format!("(*({}))", o),
                }
            }
            ExprKind::Borrow { operand, .. } => {
                let place = self.emit_lvalue(operand);
                format!("(&({}))", place)
            }
            ExprKind::Spawn { actor_name } => format!("u_spawn_{}()", actor_name),
            ExprKind::Await(operand) => {
                if let Some(res_expr) = self.current_sm_await_results.get(&expr.id).cloned() {
                    return res_expr;
                }
                let inner_ty = match self.type_info.expr_types.get(&operand.id) {
                    Some(Type::Future(inner)) => (**inner).clone(),
                    _ => self
                        .type_info
                        .expr_types
                        .get(&expr.id)
                        .cloned()
                        .unwrap_or(Type::Void),
                };
                let fut_code = self.emit_expr(operand);
                format!("u_future_await_{}({})", mangle_type(&inner_ty), fut_code)
            }
            ExprKind::Cast { expr: inner, ty } => {
                let val = self.emit_expr(inner);
                format!("(({})({}))", self.type_to_c(ty), val)
            }
            ExprKind::Try(operand) => {
                let val = self.emit_expr(operand);
                let early_drops = self
                    .drop_plan
                    .early_exit_drops
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or_default();
                match self.type_info.try_info.get(&expr.id).cloned() {
                    Some(TryKind::Result {
                        expr_enum,
                        ret_enum,
                        ok_tag,
                        err_tag,
                        err_ty,
                    }) => {
                        let t = self.next_tmp("try");
                        let e_var = self.next_tmp("err");
                        self.pre_stmts
                            .push(format!("u_type_{} {} = {};", expr_enum, t, val));
                        self.pre_stmts
                            .push(format!("if ({}.tag == {}) {{", t, err_tag));
                        self.pre_stmts.push(format!(
                            "    {} = {}.data.v{};",
                            self.param_to_c(&e_var, &err_ty),
                            t,
                            err_tag
                        ));
                        for (var_name, ty) in &early_drops {
                            if self.type_info.type_needs_drop(ty)
                                && !self.current_actor_state.contains(var_name)
                            {
                                let cname = c_ident(var_name);
                                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                                    self.pre_stmts.push(format!("    {}", line));
                                }
                            }
                        }
                        self.pre_stmts.push(format!(
                            "    return u_make_{}__Err({});",
                            ret_enum, e_var
                        ));
                        self.pre_stmts.push("}".to_string());
                        format!("{}.data.v{}", t, ok_tag)
                    }
                    Some(TryKind::Option {
                        expr_enum,
                        ret_enum,
                        some_tag,
                        none_tag,
                    }) => {
                        let t = self.next_tmp("try");
                        self.pre_stmts
                            .push(format!("u_type_{} {} = {};", expr_enum, t, val));
                        self.pre_stmts
                            .push(format!("if ({}.tag == {}) {{", t, none_tag));
                        for (var_name, ty) in &early_drops {
                            if self.type_info.type_needs_drop(ty)
                                && !self.current_actor_state.contains(var_name)
                            {
                                let cname = c_ident(var_name);
                                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                                    self.pre_stmts.push(format!("    {}", line));
                                }
                            }
                        }
                        self.pre_stmts
                            .push(format!("    return u_make_{}__None();", ret_enum));
                        self.pre_stmts.push("}".to_string());
                        format!("{}.data.v{}", t, some_tag)
                    }
                    None => val,
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let res_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Void);
                let scr_ty = self
                    .type_info
                    .expr_types
                    .get(&scrutinee.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let has_guards = arms.iter().any(|a| a.guard.is_some());
                if crate::type_checker::is_literal_match_type(&scr_ty) {
                    let scr_val = self.emit_expr(scrutinee);
                    let mtmp = self.next_tmp("mscr");
                    let res_var = self.next_tmp("mres");
                    let is_void = res_ty == Type::Void;
                    let drop_owned_scr = scr_ty == Type::OwnedStr;
                    if !is_void {
                        self.pre_stmts
                            .push(format!("{};", self.param_to_c(&res_var, &res_ty)));
                    }
                    self.pre_stmts.push("{".to_string());
                    self.pre_stmts.push(format!(
                        "    {} = {};",
                        self.param_to_c(&mtmp, &scr_ty),
                        scr_val
                    ));
                    if has_guards {
                        self.pre_stmts.push(format!("    (void){};", mtmp));
                        let matched = self.next_tmp("matched");
                        self.pre_stmts.push(format!("    bool {} = false;", matched));
                        self.pre_stmts.push(format!("    (void){};", matched));
                        let mut emitted_unconditional = false;
                        for (idx, arm) in arms.iter().enumerate() {
                            if emitted_unconditional {
                                break;
                            }
                            if matches!(
                                arm.pattern,
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_)
                            ) {
                                continue;
                            }
                            let mut ind = "    ".to_string();
                            let wrap_matched = idx > 0;
                            if wrap_matched {
                                self.pre_stmts.push(format!("{}if (!{}) {{", ind, matched));
                                ind.push_str("    ");
                            }
                            let has_pat_cond = match &arm.pattern {
                                MatchPattern::Literal(lit) => {
                                    let raw = emit_literal_match_cond_c(&mtmp, &scr_ty, lit);
                                    let cond = strip_outer_parens(&raw);
                                    self.pre_stmts.push(format!("{}if ({}) {{", ind, cond));
                                    ind.push_str("    ");
                                    true
                                }
                                _ => false,
                            };
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            if matches!(arm.pattern, MatchPattern::Ident(_)) {
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.pre_stmts.push(format!("{}{}", ind, line));
                                }
                            }
                            let body_ind = if let Some(guard) = &arm.guard {
                                let saved = std::mem::take(&mut self.pre_stmts);
                                let gval = self.emit_expr(guard);
                                let gpre = std::mem::replace(&mut self.pre_stmts, saved);
                                for line in gpre {
                                    self.pre_stmts.push(format!("{}{}", ind, line));
                                }
                                self.pre_stmts
                                    .push(format!("{}if ({}) {{", ind, strip_outer_parens(&gval)));
                                format!("{}    ", ind)
                            } else {
                                ind.clone()
                            };
                            self.pre_stmts.push(format!("{}{} = true;", body_ind, matched));
                            if drop_owned_scr {
                                self.pre_stmts
                                    .push(format!("{}u_string_drop(&{});", body_ind, mtmp));
                            }
                            let saved = std::mem::take(&mut self.pre_stmts);
                            let arm_val = self.emit_expr(&arm.value);
                            let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                            for line in inner_pre {
                                self.pre_stmts.push(format!("{}{}", body_ind, line));
                            }
                            if is_void {
                                self.pre_stmts.push(format!("{}{};", body_ind, arm_val));
                            } else {
                                self.pre_stmts
                                    .push(format!("{}{} = {};", body_ind, res_var, arm_val));
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            for (var_name, ty) in &block_drops {
                                if self.type_info.type_needs_drop(ty)
                                    && !self.current_actor_state.contains(var_name)
                                {
                                    let cname = c_ident(var_name);
                                    for line in
                                        self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                    {
                                        self.pre_stmts.push(format!("{}{}", body_ind, line));
                                    }
                                }
                            }
                            for (cname, ty) in &arm_drops {
                                if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("{}{}", body_ind, line));
                                    }
                                }
                            }
                            if arm.guard.is_some() {
                                if !arm_drops.is_empty() {
                                    self.pre_stmts.push(format!("{}}} else {{", ind));
                                    for (cname, ty) in &arm_drops {
                                        for line in self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("{}    {}", ind, line));
                                        }
                                    }
                                }
                                self.pre_stmts.push(format!("{}}}", ind));
                            } else if matches!(
                                arm.pattern,
                                MatchPattern::Wildcard | MatchPattern::Ident(_)
                            ) {
                                emitted_unconditional = true;
                            }
                            self.pop_decl_scope();
                            if has_pat_cond {
                                ind.truncate(ind.len() - 4);
                                self.pre_stmts.push(format!("{}}}", ind));
                            }
                            if wrap_matched {
                                ind.truncate(ind.len() - 4);
                                self.pre_stmts.push(format!("{}}}", ind));
                            }
                        }
                        if !emitted_unconditional {
                            self.pre_stmts.push(format!("    if (!{}) {{", matched));
                            if drop_owned_scr {
                                self.pre_stmts
                                    .push(format!("        u_string_drop(&{});", mtmp));
                            }
                            self.pre_stmts.push("        abort();".to_string());
                            self.pre_stmts.push("    }".to_string());
                        }
                        self.pre_stmts.push("}".to_string());
                        return if is_void {
                            "((void)0)".to_string()
                        } else {
                            res_var
                        };
                    }
                    let mut emitted_if = false;
                    let mut emitted_else = false;
                    for arm in arms {
                        if emitted_else {
                            break;
                        }
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                if emitted_if {
                                    self.pre_stmts.push("    } else {".to_string());
                                } else {
                                    self.pre_stmts.push("    {".to_string());
                                }
                                if drop_owned_scr {
                                    self.pre_stmts
                                        .push(format!("        u_string_drop(&{});", mtmp));
                                }
                                let saved = std::mem::take(&mut self.pre_stmts);
                                let arm_val = self.emit_expr(&arm.value);
                                let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                                for line in inner_pre {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                if is_void {
                                    self.pre_stmts.push(format!("        {};", arm_val));
                                } else {
                                    self.pre_stmts
                                        .push(format!("        {} = {};", res_var, arm_val));
                                }
                                if let Some(drops) =
                                    self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                                {
                                    for (var_name, ty) in &drops {
                                        if self.type_info.type_needs_drop(ty)
                                            && !self.current_actor_state.contains(var_name)
                                        {
                                            let cname = c_ident(var_name);
                                            for line in self
                                                .emit_var_drop_stmts(var_name, &cname, ty, false)
                                            {
                                                self.pre_stmts.push(format!("        {}", line));
                                            }
                                        }
                                    }
                                }
                                self.pre_stmts.push("    }".to_string());
                                emitted_else = true;
                            }
                            MatchPattern::Ident(_) => {
                                if emitted_if {
                                    self.pre_stmts.push("    } else {".to_string());
                                } else {
                                    self.pre_stmts.push("    {".to_string());
                                }
                                self.push_decl_scope();
                                let mut arm_drops = Vec::new();
                                let mut bind_lines = Vec::new();
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                let saved = std::mem::take(&mut self.pre_stmts);
                                let arm_val = self.emit_expr(&arm.value);
                                let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                                for line in inner_pre {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                if is_void {
                                    self.pre_stmts.push(format!("        {};", arm_val));
                                } else {
                                    self.pre_stmts
                                        .push(format!("        {} = {};", res_var, arm_val));
                                }
                                let block_drops = self
                                    .drop_plan
                                    .block_exit_drops
                                    .get(&(arm.id, 0))
                                    .cloned()
                                    .unwrap_or_default();
                                for (var_name, ty) in &block_drops {
                                    if self.type_info.type_needs_drop(ty)
                                        && !self.current_actor_state.contains(var_name)
                                    {
                                        let cname = c_ident(var_name);
                                        for line in
                                            self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                        {
                                            self.pre_stmts.push(format!("        {}", line));
                                        }
                                    }
                                }
                                for (cname, ty) in &arm_drops {
                                    if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                        for line in
                                            self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("        {}", line));
                                        }
                                    }
                                }
                                self.pop_decl_scope();
                                if drop_owned_scr {
                                    self.pre_stmts
                                        .push(format!("        u_string_drop(&{});", mtmp));
                                }
                                self.pre_stmts.push("    }".to_string());
                                emitted_else = true;
                            }
                            MatchPattern::Literal(lit) => {
                                let raw = emit_literal_match_cond_c(&mtmp, &scr_ty, lit);
                                let cond = strip_outer_parens(&raw);
                                if !emitted_if {
                                    self.pre_stmts.push(format!("    if ({}) {{", cond));
                                    emitted_if = true;
                                } else {
                                    self.pre_stmts.push(format!("    }} else if ({}) {{", cond));
                                }
                                if drop_owned_scr {
                                    self.pre_stmts
                                        .push(format!("        u_string_drop(&{});", mtmp));
                                }
                                let saved = std::mem::take(&mut self.pre_stmts);
                                let arm_val = self.emit_expr(&arm.value);
                                let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                                for line in inner_pre {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                if is_void {
                                    self.pre_stmts.push(format!("        {};", arm_val));
                                } else {
                                    self.pre_stmts
                                        .push(format!("        {} = {};", res_var, arm_val));
                                }
                                if let Some(drops) =
                                    self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                                {
                                    for (var_name, ty) in &drops {
                                        if self.type_info.type_needs_drop(ty)
                                            && !self.current_actor_state.contains(var_name)
                                        {
                                            let cname = c_ident(var_name);
                                            for line in self
                                                .emit_var_drop_stmts(var_name, &cname, ty, false)
                                            {
                                                self.pre_stmts.push(format!("        {}", line));
                                            }
                                        }
                                    }
                                }
                            }
                            MatchPattern::Variant { .. } | MatchPattern::Tuple(_) => {}
                        }
                    }
                    if emitted_if && !emitted_else {
                        self.pre_stmts.push("    } else {".to_string());
                        if drop_owned_scr {
                            self.pre_stmts
                                .push(format!("        u_string_drop(&{});", mtmp));
                        }
                        self.pre_stmts.push("        abort();".to_string());
                        self.pre_stmts.push("    }".to_string());
                    }
                    self.pre_stmts.push("}".to_string());
                    return if is_void {
                        "((void)0)".to_string()
                    } else {
                        res_var
                    };
                }

                if matches!(scr_ty, Type::Tuple(_)) {
                    let scr_is_place = is_place_expr(scrutinee);
                    let scr_val = self.emit_expr(scrutinee);
                    let mtmp = self.next_tmp("mscr");
                    let res_var = self.next_tmp("mres");
                    let is_void = res_ty == Type::Void;
                    let scr_moved = matches!(scrutinee.kind, ExprKind::Ident(_))
                        && self.drop_plan.moved_ident_exprs.contains_key(&scrutinee.id);
                    let drop_tuple_scr =
                        (!scr_is_place || scr_moved) && self.type_info.type_needs_drop(&scr_ty);
                    if !is_void {
                        self.pre_stmts
                            .push(format!("{};", self.param_to_c(&res_var, &res_ty)));
                    }
                    self.pre_stmts.push("{".to_string());
                    self.pre_stmts.push(format!(
                        "    {} = {};",
                        self.param_to_c(&mtmp, &scr_ty),
                        scr_val
                    ));
                    self.pre_stmts.push(format!("    (void){};", mtmp));
                    if has_guards {
                        let matched = self.next_tmp("matched");
                        self.pre_stmts.push(format!("    bool {} = false;", matched));
                        self.pre_stmts.push(format!("    (void){};", matched));
                        let mut emitted_unconditional = false;
                        for (idx, arm) in arms.iter().enumerate() {
                            if emitted_unconditional {
                                break;
                            }
                            let mut ind = "    ".to_string();
                            let wrap_matched = idx > 0;
                            if wrap_matched {
                                self.pre_stmts.push(format!("{}if (!{}) {{", ind, matched));
                                ind.push_str("    ");
                            }
                            let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                            let is_catch_all = cond == "true";
                            if !is_catch_all {
                                self.pre_stmts.push(format!("{}if ({}) {{", ind, cond));
                                ind.push_str("    ");
                            }
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            self.emit_match_pattern_bindings(
                                arm.id,
                                &arm.pattern,
                                &mtmp,
                                &scr_ty,
                                &mut arm_drops,
                                &mut bind_lines,
                            );
                            for line in bind_lines {
                                self.pre_stmts.push(format!("{}{}", ind, line));
                            }
                            let body_ind = if let Some(guard) = &arm.guard {
                                let saved = std::mem::take(&mut self.pre_stmts);
                                let gval = self.emit_expr(guard);
                                let gpre = std::mem::replace(&mut self.pre_stmts, saved);
                                for line in gpre {
                                    self.pre_stmts.push(format!("{}{}", ind, line));
                                }
                                self.pre_stmts
                                    .push(format!("{}if ({}) {{", ind, strip_outer_parens(&gval)));
                                format!("{}    ", ind)
                            } else {
                                ind.clone()
                            };
                            self.pre_stmts.push(format!("{}{} = true;", body_ind, matched));
                            if drop_tuple_scr {
                                let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                self.pre_stmts.push(format!("{}{}", body_ind, dcall));
                            }
                            let saved = std::mem::take(&mut self.pre_stmts);
                            let arm_val = self.emit_expr(&arm.value);
                            let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                            for line in inner_pre {
                                self.pre_stmts.push(format!("{}{}", body_ind, line));
                            }
                            if is_void {
                                self.pre_stmts.push(format!("{}{};", body_ind, arm_val));
                            } else {
                                self.pre_stmts
                                    .push(format!("{}{} = {};", body_ind, res_var, arm_val));
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            for (var_name, ty) in &block_drops {
                                if self.type_info.type_needs_drop(ty)
                                    && !self.current_actor_state.contains(var_name)
                                {
                                    let cname = c_ident(var_name);
                                    for line in
                                        self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                    {
                                        self.pre_stmts.push(format!("{}{}", body_ind, line));
                                    }
                                }
                            }
                            for (cname, ty) in &arm_drops {
                                if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("{}{}", body_ind, line));
                                    }
                                }
                            }
                            if arm.guard.is_some() {
                                if !arm_drops.is_empty() {
                                    self.pre_stmts.push(format!("{}}} else {{", ind));
                                    for (cname, ty) in &arm_drops {
                                        for line in self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("{}    {}", ind, line));
                                        }
                                    }
                                }
                                self.pre_stmts.push(format!("{}}}", ind));
                            } else if is_catch_all {
                                emitted_unconditional = true;
                            }
                            self.pop_decl_scope();
                            if !is_catch_all {
                                ind.truncate(ind.len() - 4);
                                self.pre_stmts.push(format!("{}}}", ind));
                            }
                            if wrap_matched {
                                ind.truncate(ind.len() - 4);
                                self.pre_stmts.push(format!("{}}}", ind));
                            }
                        }
                        if !emitted_unconditional {
                            self.pre_stmts.push(format!("    if (!{}) {{", matched));
                            if drop_tuple_scr {
                                let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                self.pre_stmts.push(format!("        {}", dcall));
                            }
                            self.pre_stmts.push("        abort();".to_string());
                            self.pre_stmts.push("    }".to_string());
                        }
                        self.pre_stmts.push("}".to_string());
                        return if is_void {
                            "((void)0)".to_string()
                        } else {
                            res_var
                        };
                    }
                    let mut emitted_if = false;
                    let mut emitted_else = false;
                    for arm in arms {
                        if emitted_else {
                            break;
                        }
                        let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                        let is_catch_all = cond == "true";
                        if is_catch_all {
                            if emitted_if {
                                self.pre_stmts.push("    } else {".to_string());
                            } else {
                                self.pre_stmts.push("    {".to_string());
                            }
                            emitted_else = true;
                        } else if !emitted_if {
                            self.pre_stmts.push(format!("    if ({}) {{", cond));
                            emitted_if = true;
                        } else {
                            self.pre_stmts.push(format!("    }} else if ({}) {{", cond));
                        }
                        self.push_decl_scope();
                        let mut arm_drops = Vec::new();
                        let mut bind_lines = Vec::new();
                        self.emit_match_pattern_bindings(
                            arm.id,
                            &arm.pattern,
                            &mtmp,
                            &scr_ty,
                            &mut arm_drops,
                            &mut bind_lines,
                        );
                        for line in bind_lines {
                            self.pre_stmts.push(format!("        {}", line));
                        }
                        let saved = std::mem::take(&mut self.pre_stmts);
                        let arm_val = self.emit_expr(&arm.value);
                        let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                        for line in inner_pre {
                            self.pre_stmts.push(format!("        {}", line));
                        }
                        if is_void {
                            self.pre_stmts.push(format!("        {};", arm_val));
                        } else {
                            self.pre_stmts
                                .push(format!("        {} = {};", res_var, arm_val));
                        }
                        let block_drops = self
                            .drop_plan
                            .block_exit_drops
                            .get(&(arm.id, 0))
                            .cloned()
                            .unwrap_or_default();
                        for (var_name, ty) in &block_drops {
                            if self.type_info.type_needs_drop(ty)
                                && !self.current_actor_state.contains(var_name)
                            {
                                let cname = c_ident(var_name);
                                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                            }
                        }
                        for (cname, ty) in &arm_drops {
                            if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                            }
                        }
                        self.pop_decl_scope();
                        if is_catch_all {
                            self.pre_stmts.push("    }".to_string());
                        }
                    }
                    if emitted_if && !emitted_else {
                        self.pre_stmts.push("    } else {".to_string());
                        if drop_tuple_scr {
                            let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                            self.pre_stmts.push(format!("        {}", dcall));
                        }
                        self.pre_stmts.push("        abort();".to_string());
                        self.pre_stmts.push("    }".to_string());
                    }
                    if drop_tuple_scr {
                        let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                        self.pre_stmts.push(format!("    {}", dcall));
                    }
                    self.pre_stmts.push("}".to_string());
                    return if is_void {
                        "((void)0)".to_string()
                    } else {
                        res_var
                    };
                }

                let (is_ref, enum_name) = match &scr_ty {
                    Type::Ref { inner, .. } => match inner.as_ref() {
                        Type::Named(n) => (true, n.clone()),
                        _ => (true, String::new()),
                    },
                    Type::Named(n) => (false, n.clone()),
                    _ => (false, String::new()),
                };
                let scr_val = self.emit_expr(scrutinee);
                let mtmp = self.next_tmp("mscr");
                let res_var = self.next_tmp("mres");
                let is_void = res_ty == Type::Void;
                if !is_void {
                    self.pre_stmts
                        .push(format!("{};", self.param_to_c(&res_var, &res_ty)));
                }
                self.pre_stmts.push("{".to_string());
                self.pre_stmts.push(format!(
                    "    {} = {};",
                    self.param_to_c(&mtmp, &scr_ty),
                    scr_val
                ));
                let tag_expr = if is_ref {
                    format!("{}->tag", mtmp)
                } else {
                    format!("{}.tag", mtmp)
                };
                let enum_needs_drop = self
                    .type_info
                    .enums
                    .get(&enum_name)
                    .map(|e| e.needs_drop)
                    .unwrap_or(false);
                if has_guards {
                    self.pre_stmts.push(format!("    (void){};", mtmp));
                    let matched = self.next_tmp("matched");
                    self.pre_stmts.push(format!("    bool {} = false;", matched));
                    self.pre_stmts.push(format!("    (void){};", matched));
                    let mut emitted_unconditional = false;
                    for (idx, arm) in arms.iter().enumerate() {
                        if emitted_unconditional {
                            break;
                        }
                        if matches!(
                            arm.pattern,
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_)
                        ) {
                            continue;
                        }
                        let mut ind = "    ".to_string();
                        let wrap_matched = idx > 0;
                        if wrap_matched {
                            self.pre_stmts.push(format!("{}if (!{}) {{", ind, matched));
                            ind.push_str("    ");
                        }
                        self.push_decl_scope();
                        let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                        let mut arm_drops = Vec::new();
                        let mut has_tag_cond = false;
                        let mut needs_scr_drop_on_match = false;
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Ident(_) => {
                                let mut bind_lines = Vec::new();
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                for line in bind_lines {
                                    self.pre_stmts.push(format!("{}{}", ind, line));
                                }
                                needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Variant { binding, .. } => {
                                let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                                self.pre_stmts
                                    .push(format!("{}if ({} == {}) {{", ind, tag_expr, tag));
                                ind.push_str("    ");
                                has_tag_cond = true;
                                if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info)
                                {
                                    if bname != "_" {
                                        self.bind_var_decl(bname, arm.id);
                                        let cb = c_ident(bname);
                                        if is_ref {
                                            self.pre_stmts.push(format!(
                                                "{}{} = &({}->data.v{});",
                                                ind,
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            self.pre_stmts.push(format!("{}(void){};", ind, cb));
                                        } else {
                                            self.pre_stmts.push(format!(
                                                "{}{} = {}.data.v{};",
                                                ind,
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            self.pre_stmts.push(format!("{}(void){};", ind, cb));
                                            if self.type_info.type_needs_drop(bty) {
                                                self.pre_stmts.push(format!(
                                                    "{}bool __drop_{1} = true; (void)__drop_{1};",
                                                    ind, cb
                                                ));
                                                if let Some(fields) =
                                                    self.partial_moved_fields_for_decl(arm.id, bname)
                                                {
                                                    for (field_key, _) in fields {
                                                        let flag =
                                                            format!("__drop_{}_{}", cb, field_key);
                                                        self.pre_stmts.push(format!(
                                                            "{}bool {1} = true; (void){1};",
                                                            ind, flag
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                                    }
                                } else {
                                    needs_scr_drop_on_match = !is_ref && enum_needs_drop;
                                }
                            }
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_) => {}
                        }
                        let body_ind = if let Some(guard) = &arm.guard {
                            let saved = std::mem::take(&mut self.pre_stmts);
                            let gval = self.emit_expr(guard);
                            let gpre = std::mem::replace(&mut self.pre_stmts, saved);
                            for line in gpre {
                                self.pre_stmts.push(format!("{}{}", ind, line));
                            }
                            self.pre_stmts
                                .push(format!("{}if ({}) {{", ind, strip_outer_parens(&gval)));
                            format!("{}    ", ind)
                        } else {
                            ind.clone()
                        };
                        self.pre_stmts.push(format!("{}{} = true;", body_ind, matched));
                        if needs_scr_drop_on_match {
                            self.pre_stmts
                                .push(format!("{}u_drop_{}(&{});", body_ind, enum_name, mtmp));
                        }
                        let saved = std::mem::take(&mut self.pre_stmts);
                        let arm_val = self.emit_expr(&arm.value);
                        let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                        for line in inner_pre {
                            self.pre_stmts.push(format!("{}{}", body_ind, line));
                        }
                        if is_void {
                            self.pre_stmts.push(format!("{}{};", body_ind, arm_val));
                        } else {
                            self.pre_stmts
                                .push(format!("{}{} = {};", body_ind, res_var, arm_val));
                        }
                        let block_drops = self
                            .drop_plan
                            .block_exit_drops
                            .get(&(arm.id, 0))
                            .cloned()
                            .unwrap_or_default();
                        for (var_name, ty) in &block_drops {
                            if self.type_info.type_needs_drop(ty)
                                && !self.current_actor_state.contains(var_name)
                            {
                                let cname = c_ident(var_name);
                                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                                    self.pre_stmts.push(format!("{}{}", body_ind, line));
                                }
                            }
                        }
                        for (cname, ty) in &arm_drops {
                            if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                    self.pre_stmts.push(format!("{}{}", body_ind, line));
                                }
                            }
                        }
                        if arm.guard.is_some() {
                            if !arm_drops.is_empty() {
                                self.pre_stmts.push(format!("{}}} else {{", ind));
                                for (cname, ty) in &arm_drops {
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("{}    {}", ind, line));
                                    }
                                }
                            }
                            self.pre_stmts.push(format!("{}}}", ind));
                        } else if matches!(
                            arm.pattern,
                            MatchPattern::Wildcard | MatchPattern::Ident(_)
                        ) {
                            emitted_unconditional = true;
                        }
                        self.pop_decl_scope();
                        if has_tag_cond {
                            ind.truncate(ind.len() - 4);
                            self.pre_stmts.push(format!("{}}}", ind));
                        }
                        if wrap_matched {
                            ind.truncate(ind.len() - 4);
                            self.pre_stmts.push(format!("{}}}", ind));
                        }
                    }
                    if !emitted_unconditional {
                        self.pre_stmts.push(format!("    if (!{}) {{", matched));
                        if !is_ref && enum_needs_drop {
                            self.pre_stmts
                                .push(format!("        u_drop_{}(&{});", enum_name, mtmp));
                        }
                        self.pre_stmts.push("        abort();".to_string());
                        self.pre_stmts.push("    }".to_string());
                    }
                    self.pre_stmts.push("}".to_string());
                    return if is_void {
                        "((void)0)".to_string()
                    } else {
                        res_var
                    };
                }
                self.pre_stmts.push(format!("    switch ({}) {{", tag_expr));
                let has_wildcard = arms
                    .iter()
                    .any(|a| matches!(a.pattern, MatchPattern::Wildcard | MatchPattern::Ident(_)));

                for arm in arms {
                    self.push_decl_scope();
                    let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                    match &arm.pattern {
                        MatchPattern::Wildcard => {
                            self.pre_stmts.push("        default: {".to_string());
                            if !is_ref && enum_needs_drop {
                                self.pre_stmts
                                    .push(format!("            u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Ident(_) => {
                            self.pre_stmts.push("        default: {".to_string());
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            self.emit_match_pattern_bindings(
                                arm.id,
                                &arm.pattern,
                                &mtmp,
                                &scr_ty,
                                &mut arm_drops,
                                &mut bind_lines,
                            );
                            for line in bind_lines {
                                self.pre_stmts.push(format!("            {}", line));
                            }
                            if !is_ref && enum_needs_drop {
                                self.pre_stmts
                                    .push(format!("            u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Variant { binding, .. } => {
                            let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                            self.pre_stmts.push(format!("        case {}: {{", tag));
                            if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info) {
                                if bname != "_" {
                                    self.bind_var_decl(bname, arm.id);
                                    let cb = c_ident(bname);
                                    if is_ref {
                                        self.pre_stmts.push(format!(
                                            "            {} = &({}->data.v{});",
                                            self.param_to_c(&cb, bty),
                                            mtmp,
                                            tag
                                        ));
                                        self.pre_stmts.push(format!("            (void){};", cb));
                                    } else {
                                        self.pre_stmts.push(format!(
                                            "            {} = {}.data.v{};",
                                            self.param_to_c(&cb, bty),
                                            mtmp,
                                            tag
                                        ));
                                        self.pre_stmts.push(format!("            (void){};", cb));
                                        if self.type_info.type_needs_drop(bty) {
                                            self.pre_stmts.push(format!(
                                                "            bool __drop_{0} = true; (void)__drop_{0};",
                                                cb
                                            ));
                                            if let Some(fields) =
                                                self.partial_moved_fields_for_decl(arm.id, bname)
                                            {
                                                for (field_key, _) in fields {
                                                    let flag =
                                                        format!("__drop_{}_{}", cb, field_key);
                                                    self.pre_stmts.push(format!(
                                                        "            bool {0} = true; (void){0};",
                                                        flag
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                } else if !is_ref && enum_needs_drop {
                                    self.pre_stmts.push(format!(
                                        "            u_drop_{}(&{});",
                                        enum_name, mtmp
                                    ));
                                }
                            } else if !is_ref && enum_needs_drop {
                                self.pre_stmts
                                    .push(format!("            u_drop_{}(&{});", enum_name, mtmp));
                            }
                        }
                        MatchPattern::Literal(_) | MatchPattern::Tuple(_) => {}
                    }

                    // Isolate nested pre_stmts emitted inside this arm expression!
                    let saved = std::mem::take(&mut self.pre_stmts);
                    let arm_val = self.emit_expr(&arm.value);
                    let inner_pre = std::mem::replace(&mut self.pre_stmts, saved);
                    for line in inner_pre {
                        self.pre_stmts.push(format!("            {}", line));
                    }
                    if is_void {
                        self.pre_stmts.push(format!("            {};", arm_val));
                    } else {
                        self.pre_stmts
                            .push(format!("            {} = {};", res_var, arm_val));
                    }
                    if let Some(drops) = self.drop_plan.block_exit_drops.get(&(arm.id, 0)).cloned()
                    {
                        for (var_name, ty) in &drops {
                            if self.type_info.type_needs_drop(ty)
                                && !self.current_actor_state.contains(var_name)
                            {
                                let cname = c_ident(var_name);
                                for line in self.emit_var_drop_stmts(var_name, &cname, ty, false) {
                                    self.pre_stmts.push(format!("            {}", line));
                                }
                            }
                        }
                    }
                    self.pop_decl_scope();
                    self.pre_stmts.push("        } break;".to_string());
                }
                if !has_wildcard {
                    self.pre_stmts.push("        default: abort();".to_string());
                }
                self.pre_stmts.push("    }".to_string());
                self.pre_stmts.push("}".to_string());
                if is_void {
                    "((void)0)".to_string()
                } else {
                    res_var
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                let res_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Void);
                let cond_val = self.emit_expr(condition);
                let is_void = res_ty == Type::Void;
                let res_var = self.next_tmp("ifres");
                if !is_void {
                    self.pre_stmts
                        .push(format!("{};", self.param_to_c(&res_var, &res_ty)));
                }
                self.pre_stmts
                    .push(format!("if ({}) {{", strip_outer_parens(&cond_val)));
                let saved_then = std::mem::take(&mut self.pre_stmts);
                self.push_decl_scope();
                let then_val = self.emit_expr(then_expr);
                self.pop_decl_scope();
                let inner_then = std::mem::replace(&mut self.pre_stmts, saved_then);
                for line in inner_then {
                    self.pre_stmts.push(format!("    {}", line));
                }
                if is_void {
                    self.pre_stmts.push(format!("    {};", then_val));
                } else {
                    self.pre_stmts.push(format!("    {} = {};", res_var, then_val));
                }
                self.pre_stmts.push("} else {".to_string());
                let saved_else = std::mem::take(&mut self.pre_stmts);
                self.push_decl_scope();
                let else_val = self.emit_expr(else_expr);
                self.pop_decl_scope();
                let inner_else = std::mem::replace(&mut self.pre_stmts, saved_else);
                for line in inner_else {
                    self.pre_stmts.push(format!("    {}", line));
                }
                if is_void {
                    self.pre_stmts.push(format!("    {};", else_val));
                } else {
                    self.pre_stmts.push(format!("    {} = {};", res_var, else_val));
                }
                self.pre_stmts.push("}".to_string());
                if is_void {
                    "((void)0)".to_string()
                } else {
                    res_var
                }
            }
            ExprKind::Block { stmts, tail } => {
                let res_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Void);
                let is_void = res_ty == Type::Void;
                let res_var = self.next_tmp("blk");
                if !is_void {
                    self.pre_stmts
                        .push(format!("{};", self.param_to_c(&res_var, &res_ty)));
                }
                let saved_out = std::mem::take(&mut self.out);
                let saved_indent = self.indent;
                let saved_pre = std::mem::take(&mut self.pre_stmts);
                self.indent = 1;
                self.last_emitted_line = 0;
                self.push_decl_scope();
                for s in stmts {
                    self.emit_stmt(s);
                }
                let tail_val = self.emit_expr(tail);
                self.flush_pre_stmts();
                if is_void {
                    self.emit_line(&format!("{};", tail_val));
                } else {
                    self.emit_line(&format!("{} = {};", res_var, tail_val));
                }
                if let Some(drops) = self.drop_plan.block_exit_drops.get(&(expr.id, 0)).cloned() {
                    self.emit_drops(&drops);
                }
                self.pop_decl_scope();
                let block_body = std::mem::replace(&mut self.out, saved_out);
                self.indent = saved_indent;
                self.pre_stmts = saved_pre;
                self.last_emitted_line = 0;

                self.pre_stmts.push("{".to_string());
                for line in block_body.lines() {
                    self.pre_stmts.push(line.to_string());
                }
                self.pre_stmts.push("}".to_string());

                if is_void {
                    "((void)0)".to_string()
                } else {
                    res_var
                }
            }
            ExprKind::FieldAccess { receiver, field } => {
                let r = self.emit_expr(receiver);
                let recv_ty = self.type_info.expr_types.get(&receiver.id);
                let is_ptr = matches!(
                    recv_ty,
                    Some(Type::Ref { .. } | Type::Box(_) | Type::ActorRef(_))
                ) || matches!(receiver.kind, ExprKind::SelfValue);
                let access = if is_ptr {
                    format!("({})->{}", r, field)
                } else {
                    format!("({}).{}", r, field)
                };
                if let Some((var_name, field_key)) =
                    self.drop_plan.moved_field_exprs.get(&expr.id)
                {
                    let flag = self.field_drop_flag(var_name, field_key);
                    return format!("({} = false, {})", flag, access);
                }
                access
            }
            ExprKind::Tuple(elems) => {
                let tup_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or_else(|| Type::Tuple(vec![Type::I32; elems.len()]));
                let m = mangle_type(&tup_ty);
                if elems.is_empty() {
                    format!("(u_tup_{}){{ ._empty = 0 }}", m)
                } else {
                    let parts: Vec<String> = elems
                        .iter()
                        .enumerate()
                        .map(|(i, e)| format!(".f{} = {}", i, self.emit_expr(e)))
                        .collect();
                    format!("(u_tup_{}){{ {} }}", m, parts.join(", "))
                }
            }
            ExprKind::TupleIndex { receiver, index } => {
                let r = self.emit_expr(receiver);
                let recv_ty = self.type_info.expr_types.get(&receiver.id);
                let is_ptr = matches!(
                    recv_ty,
                    Some(Type::Ref { .. } | Type::Box(_) | Type::ActorRef(_))
                ) || matches!(receiver.kind, ExprKind::SelfValue);
                let access = if is_ptr {
                    format!("({})->f{}", r, index)
                } else {
                    format!("({}).f{}", r, index)
                };
                if let Some((var_name, field_key)) =
                    self.drop_plan.moved_field_exprs.get(&expr.id)
                {
                    let flag = self.field_drop_flag(var_name, field_key);
                    return format!("({} = false, {})", flag, access);
                }
                access
            }
            ExprKind::Index { target, index } => {
                let elem_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let m = mangle_type(&elem_ty);
                let vptr = self.emit_vec_ptr(target);
                let idx = self.emit_expr(index);
                format!("(*u_vec_at_{}({}, {}))", m, vptr, idx)
            }
            ExprKind::Call { callee, args, .. } => self.emit_call(expr.id, callee, args),
            ExprKind::CallExpr { callee, args } => {
                let callee_ty = self
                    .type_info
                    .expr_types
                    .get(&callee.id)
                    .cloned()
                    .unwrap_or(Type::Function {
                        params: Vec::new(),
                        ret: Box::new(Type::Void),
                    });
                let fn_val = self.emit_expr(callee);
                let fn_tmp = self.next_tmp("fn");
                self.pre_stmts.push(format!(
                    "{} = {};",
                    self.param_to_c(&fn_tmp, &callee_ty),
                    fn_val
                ));
                let mut call_args = vec![format!("(const void*){}.env", fn_tmp)];
                call_args.extend(self.emit_args_ordered(args));
                format!("{}.call({})", fn_tmp, call_args.join(", "))
            }
            ExprKind::Closure { .. } => {
                let expr_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Function {
                        params: Vec::new(),
                        ret: Box::new(Type::Void),
                    });
                let m = mangle_type(&expr_ty);
                let cl_tmp = self.next_tmp("cl");
                self.pre_stmts.push(format!(
                    "u_fn_{} {} = {{ .call = u_closure_{}, .env = {{0}} }};",
                    m, cl_tmp, expr.id
                ));
                if let Some(cinfo) = self.type_info.closure_info.get(&expr.id).cloned() {
                    if !cinfo.captures.is_empty() {
                        let inits: Vec<String> = cinfo
                            .captures
                            .iter()
                            .map(|(cap_name, _)| {
                                let cname = c_ident(cap_name);
                                let val = if self.current_actor_state.contains(cap_name) {
                                    format!("self->{}", cap_name)
                                } else if self.current_sm_frame_vars.contains(cap_name) {
                                    format!("__sm->{}", cname)
                                } else {
                                    cname.clone()
                                };
                                format!(".{} = {}", cname, val)
                            })
                            .collect();
                        self.pre_stmts.push(format!(
                            "{{ u_env_{0} __e = {{ {1} }}; memcpy({2}.env, &__e, sizeof(u_env_{0})); }}",
                            expr.id,
                            inits.join(", "),
                            cl_tmp
                        ));
                    }
                }
                cl_tmp
            }
            ExprKind::MethodCall {
                receiver,
                method: _,
                args,
            } => self.emit_method_call(expr.id, receiver, args),
        };
        if let Some((concrete, trait_name, _)) = self.type_info.dyn_coercions.get(&expr.id).cloned()
        {
            format!(
                "((u_dyn_{0}){{ (void*)({1}), &u_vtbl_{0}__{2} }})",
                trait_name, raw, concrete
            )
        } else {
            raw
        }
    }

    fn emit_expr_hoisted(&mut self, expr: &Expression, prefix: &str) -> String {
        let val = self.emit_expr(expr);
        if matches!(expr.kind, ExprKind::Literal(_)) {
            return val;
        }
        if let Some((_, trait_name, _)) = self.type_info.dyn_coercions.get(&expr.id).cloned() {
            let tmp = self.next_tmp(prefix);
            self.pre_stmts
                .push(format!("u_dyn_{} {} = {};", trait_name, tmp, val));
            return tmp;
        }
        let Some(ty) = self.type_info.expr_types.get(&expr.id).cloned() else {
            return val;
        };
        if matches!(ty, Type::Void | Type::DynTrait(_)) {
            return val;
        }
        let tmp = self.next_tmp(prefix);
        self.pre_stmts
            .push(format!("{} = {};", self.param_to_c(&tmp, &ty), val));
        tmp
    }

    fn emit_args_ordered(&mut self, args: &[Expression]) -> Vec<String> {
        let need_hoist = args.len() >= 2 && args.iter().any(expr_may_have_side_effects);
        if !need_hoist {
            return args.iter().map(|a| self.emit_expr(a)).collect();
        }
        args.iter()
            .map(|a| self.emit_expr_hoisted(a, "arg"))
            .collect()
    }

    fn emit_call(&mut self, call_id: NodeId, callee: &str, args: &[Expression]) -> String {
        if self.type_info.indirect_calls.contains(&call_id) {
            let fn_var = if self.current_actor_state.contains(callee) {
                format!("self->{}", callee)
            } else if self.current_sm_frame_vars.contains(callee) {
                format!("__sm->{}", c_ident(callee))
            } else {
                c_ident(callee)
            };
            let mut call_args = vec![format!("(const void*){}.env", fn_var)];
            call_args.extend(self.emit_args_ordered(args));
            return format!("{}.call({})", fn_var, call_args.join(", "));
        }
        match callee {
            "print" => {
                let arg = &args[0];
                let arg_ty = self
                    .type_info
                    .expr_types
                    .get(&arg.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let v = self.emit_expr(arg);
                match arg_ty {
                    Type::I8 | Type::I16 => format!("u_print_i32((int32_t)({}))", v),
                    Type::I32 => format!("u_print_i32({})", v),
                    Type::I64 => format!("u_print_i64({})", v),
                    Type::U64 => format!("u_print_u64({})", v),
                    Type::U8 | Type::U16 | Type::U32 | Type::USize => {
                        format!("u_print_u64((uint64_t)({}))", v)
                    }
                    Type::Char => format!("u_print_char({})", v),
                    Type::F32 => format!("u_print_f64((double)({}))", v),
                    Type::F64 => format!("u_print_f64({})", v),
                    Type::Bool => format!("u_print_bool({})", v),
                    Type::Str => format!("u_print_str({})", v),
                    Type::OwnedStr => format!("u_print_string(&({}))", v),
                    Type::Ptr => format!("u_print_ptr({})", v),
                    Type::Ref { inner, .. } => match *inner {
                        Type::OwnedStr => format!("u_print_string({})", v),
                        Type::I8 | Type::I16 => format!("u_print_i32((int32_t)(*({})))", v),
                        Type::I32 => format!("u_print_i32(*({}))", v),
                        Type::I64 => format!("u_print_i64(*({}))", v),
                        Type::U64 => format!("u_print_u64(*({}))", v),
                        Type::U8 | Type::U16 | Type::U32 | Type::USize => {
                            format!("u_print_u64((uint64_t)(*({})))", v)
                        }
                        Type::Char => format!("u_print_char(*({}))", v),
                        Type::F32 => format!("u_print_f64((double)(*({})))", v),
                        Type::F64 => format!("u_print_f64(*({}))", v),
                        Type::Bool => format!("u_print_bool(*({}))", v),
                        _ => format!("u_print_ptr({})", v),
                    },
                    _ => format!("u_print_i32((int32_t)({}))", v),
                }
            }
            "print_int" => {
                let arg_ty = self
                    .type_info
                    .expr_types
                    .get(&args[0].id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let v = self.emit_expr(&args[0]);
                match arg_ty {
                    Type::I64 => format!("u_print_i64({})", v),
                    Type::U64 => format!("u_print_u64({})", v),
                    Type::U8 | Type::U16 | Type::U32 | Type::USize => {
                        format!("u_print_u64((uint64_t)({}))", v)
                    }
                    Type::I8 | Type::I16 => format!("u_print_i32((int32_t)({}))", v),
                    _ => format!("u_print_i32({})", v),
                }
            }
            "print_str" => {
                let arg_ty = self
                    .type_info
                    .expr_types
                    .get(&args[0].id)
                    .cloned()
                    .unwrap_or(Type::Str);
                let v = self.emit_expr(&args[0]);
                match arg_ty {
                    Type::OwnedStr => format!("u_print_string(&({}))", v),
                    Type::Ref { .. } => format!("u_print_string({})", v),
                    _ => format!("u_print_str({})", v),
                }
            }
            "string_from" => format!("u_string_from({})", self.emit_expr(&args[0])),
            "string_concat" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_string_concat({}, {})", ordered[0], ordered[1])
            }
            "string_len" => format!("u_string_len({})", self.emit_expr(&args[0])),
            "str_byte_at" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_byte_at({}, (int64_t)({}))", ordered[0], ordered[1])
            }
            "str_utf8_len" => format!("u_str_utf8_len({})", self.emit_expr(&args[0])),
            "string_eq" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_string_eq({}, {})", ordered[0], ordered[1])
            }
            "fs_read_raw" => format!("u_fs_read_raw({})", self.emit_expr(&args[0])),
            "fs_read_bytes_raw" => format!("u_fs_read_bytes_raw({})", self.emit_expr(&args[0])),
            "fs_write_raw" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_fs_write_raw({}, {})", ordered[0], ordered[1])
            }
            "fs_write_bytes_raw" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_fs_write_bytes_raw({}, {})", ordered[0], ordered[1])
            }
            "fs_append_raw" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_fs_append_raw({}, {})", ordered[0], ordered[1])
            }
            "fs_exists" => format!("u_fs_exists({})", self.emit_expr(&args[0])),
            "fs_remove" => format!("u_fs_remove({})", self.emit_expr(&args[0])),
            "fs_create_dir_raw" => format!("u_fs_create_dir_raw({})", self.emit_expr(&args[0])),
            "fs_remove_dir_raw" => format!("u_fs_remove_dir_raw({})", self.emit_expr(&args[0])),
            "fs_read_dir_raw" => format!("u_fs_read_dir_raw({})", self.emit_expr(&args[0])),
            "fs_rename_raw" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_fs_rename_raw({}, {})", ordered[0], ordered[1])
            }
            "fs_is_dir_raw" => format!("u_fs_is_dir_raw({})", self.emit_expr(&args[0])),
            "fs_is_file_raw" => format!("u_fs_is_file_raw({})", self.emit_expr(&args[0])),
            "fs_file_size_raw" => format!("u_fs_file_size_raw({})", self.emit_expr(&args[0])),
            "crypto_random_bytes_raw" => format!(
                "u_crypto_random_bytes_raw((int64_t)({}))",
                self.emit_expr(&args[0])
            ),
            "io_last_ok" => "u_io_last_ok()".to_string(),
            "io_last_errno" => "u_io_last_errno()".to_string(),
            "io_read_line" => "u_io_read_line()".to_string(),
            "io_eprint" => format!("u_io_eprint({})", self.emit_expr(&args[0])),
            "env_get_raw" => format!("u_env_get_raw({})", self.emit_expr(&args[0])),
            "env_has" => format!("u_env_has({})", self.emit_expr(&args[0])),
            "time_now_ms" => "u_time_now_ms()".to_string(),
            "time_monotonic_ms" => "u_time_monotonic_ms()".to_string(),
            "time_sleep_ms" => format!("u_time_sleep_ms((int64_t)({}))", self.emit_expr(&args[0])),
            "actor_cancel" => format!("u_actor_cancel((void*)({}))", self.emit_expr(&args[0])),
            "actor_is_cancelled" => {
                format!("u_actor_is_cancelled((void*)({}))", self.emit_expr(&args[0]))
            }
            "actor_terminate" => format!("u_actor_terminate((void*)({}))", self.emit_expr(&args[0])),
            "actor_is_terminated" => {
                format!(
                    "u_actor_is_terminated((void*)({}))",
                    self.emit_expr(&args[0])
                )
            }
            "actor_send_timeout" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_actor_send_timeout_ms((void*)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "actor_call_timeout" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_actor_call_timeout_ms((void*)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "int_to_string" => format!("u_int_to_string((int64_t)({}))", self.emit_expr(&args[0])),
            "float_to_string" => {
                format!("u_float_to_string((double)({}))", self.emit_expr(&args[0]))
            }
            "str_replace" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_str_replace({}, {}, {})",
                    ordered[0], ordered[1], ordered[2]
                )
            }
            "str_to_upper" => format!("u_str_to_upper({})", self.emit_expr(&args[0])),
            "str_to_lower" => format!("u_str_to_lower({})", self.emit_expr(&args[0])),
            "str_parse_f64" => format!("u_str_parse_f64({})", self.emit_expr(&args[0])),
            "ui_get_state" => format!(
                "u_string_from(u_gui_active_get_state((int32_t)({})))",
                self.emit_expr(&args[0])
            ),
            "ui_get_textfield" => format!(
                "u_string_from(u_gui_active_get_textfield((int32_t)({})))",
                self.emit_expr(&args[0])
            ),
            "ui_set_state" | "ui_set_textfield" => {
                let c_fn = if callee == "ui_set_state" {
                    "u_gui_active_set_state"
                } else {
                    "u_gui_active_set_textfield"
                };
                let arg_ty = self
                    .type_info
                    .expr_types
                    .get(&args[1].id)
                    .cloned()
                    .unwrap_or(Type::Str);
                let slot_expr = self.emit_expr(&args[0]);
                match arg_ty {
                    Type::OwnedStr => {
                        let slot_tmp = self.next_tmp("uislot");
                        self.pre_stmts
                            .push(format!("int32_t {} = (int32_t)({});", slot_tmp, slot_expr));
                        let val_expr = self.emit_expr(&args[1]);
                        let tmp = self.next_tmp("uistr");
                        self.pre_stmts
                            .push(format!("u_string_t {} = {};", tmp, val_expr));
                        self.pre_stmts.push(format!(
                            "{}({}, {}.data ? {}.data : \"\");",
                            c_fn, slot_tmp, tmp, tmp
                        ));
                        self.pre_stmts.push(format!("u_string_drop(&{});", tmp));
                        "((void)0)".to_string()
                    }
                    Type::Ref { .. } => {
                        let slot_tmp = self.next_tmp("uislot");
                        self.pre_stmts
                            .push(format!("int32_t {} = (int32_t)({});", slot_tmp, slot_expr));
                        let val_expr = self.emit_expr(&args[1]);
                        let tmp = self.next_tmp("uistr_ref");
                        self.pre_stmts
                            .push(format!("const u_string_t* {} = {};", tmp, val_expr));
                        format!(
                            "{}({}, ({} && {}->data) ? {}->data : \"\")",
                            c_fn, slot_tmp, tmp, tmp, tmp
                        )
                    }
                    _ => {
                        let val_expr = self.emit_expr(&args[1]);
                        format!("{}((int32_t)({}), {})", c_fn, slot_expr, val_expr)
                    }
                }
            }
            "ui_set_textfield_readonly" => format!(
                "u_gui_active_set_textfield_readonly((int32_t)({}), (int32_t)(({}) ? 1 : 0))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "ui_on_change" => {
                if let ExprKind::Ident(name) = &args[0].kind {
                    let fn_name = self
                        .type_info
                        .fn_value_idents
                        .get(&args[0].id)
                        .map(|s| s.as_str())
                        .unwrap_or(name.as_str());
                    if let Some(sig) = self.type_info.functions.get(fn_name) {
                        if sig.params.is_empty() && sig.return_type == Type::Void {
                            return format!(
                                "u_gui_active_set_on_change({})",
                                self.fn_c_name(fn_name)
                            );
                        }
                    }
                }
                "u_gui_active_set_on_change(NULL)".to_string()
            }
            "str_slice" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_str_slice({}, (int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1], ordered[2]
                )
            }
            "str_find" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_find({}, {})", ordered[0], ordered[1])
            }
            "str_contains" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_contains({}, {})", ordered[0], ordered[1])
            }
            "str_starts_with" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_starts_with({}, {})", ordered[0], ordered[1])
            }
            "str_ends_with" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_ends_with({}, {})", ordered[0], ordered[1])
            }
            "str_trim" => format!("u_str_trim({})", self.emit_expr(&args[0])),
            "str_parse_i64" => format!("u_str_parse_i64({})", self.emit_expr(&args[0])),
            "str_split" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_str_split({}, {})", ordered[0], ordered[1])
            }
            "env_args" => "u_env_args()".to_string(),
            "proc_exec" => format!("u_proc_exec({})", self.emit_expr(&args[0])),
            "proc_exit" => format!("u_proc_exit((int32_t)({}))", self.emit_expr(&args[0])),
            "net_tcp_listen" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_net_tcp_listen({}, (int32_t)({}))", ordered[0], ordered[1])
            }
            "net_tcp_local_port" => {
                format!("u_net_tcp_local_port((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "net_tcp_accept" => {
                format!("u_net_tcp_accept((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "net_tcp_connect" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_net_tcp_connect({}, (int32_t)({}))", ordered[0], ordered[1])
            }
            "net_tcp_write" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_net_tcp_write((int64_t)({}), {})", ordered[0], ordered[1])
            }
            "net_tcp_read" => format!(
                "u_net_tcp_read((int64_t)({}), (int64_t)({}))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "net_tcp_set_timeout_ms" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_net_tcp_set_timeout_ms((int64_t)({}), (int32_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "net_dns_resolve" => format!("u_net_dns_resolve({})", self.emit_expr(&args[0])),
            "net_udp_bind" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_net_udp_bind({}, (int32_t)({}))", ordered[0], ordered[1])
            }
            "net_udp_send_to" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_net_udp_send_to((int64_t)({}), {}, (int32_t)({}), {})",
                    ordered[0], ordered[1], ordered[2], ordered[3]
                )
            }
            "net_udp_recv_from" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_net_udp_recv_from((int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "net_tcp_close" => format!("u_net_tcp_close((int64_t)({}))", self.emit_expr(&args[0])),
            "sync_mutex_new" => "u_sync_mutex_new()".to_string(),
            "sync_mutex_lock" => format!("u_sync_mutex_lock((int64_t)({}))", self.emit_expr(&args[0])),
            "sync_mutex_try_lock" => {
                format!("u_sync_mutex_try_lock((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_mutex_unlock" => {
                format!("u_sync_mutex_unlock((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_mutex_destroy" => {
                format!("u_sync_mutex_destroy((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_rwlock_new" => "u_sync_rwlock_new()".to_string(),
            "sync_rwlock_read_lock" => {
                format!("u_sync_rwlock_read_lock((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_rwlock_try_read_lock" => format!(
                "u_sync_rwlock_try_read_lock((int64_t)({}))",
                self.emit_expr(&args[0])
            ),
            "sync_rwlock_read_unlock" => {
                format!("u_sync_rwlock_read_unlock((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_rwlock_write_lock" => {
                format!("u_sync_rwlock_write_lock((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_rwlock_try_write_lock" => format!(
                "u_sync_rwlock_try_write_lock((int64_t)({}))",
                self.emit_expr(&args[0])
            ),
            "sync_rwlock_write_unlock" => format!(
                "u_sync_rwlock_write_unlock((int64_t)({}))",
                self.emit_expr(&args[0])
            ),
            "sync_rwlock_destroy" => {
                format!("u_sync_rwlock_destroy((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_new" => {
                format!("u_sync_chan_i64_new((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_send" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_chan_i64_send((int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "sync_chan_i64_try_send" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_chan_i64_try_send((int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "sync_chan_i64_recv" => {
                format!("u_sync_chan_i64_recv((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_try_recv" => {
                format!("u_sync_chan_i64_try_recv((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_close" => {
                format!("u_sync_chan_i64_close((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_is_closed" => {
                format!("u_sync_chan_i64_is_closed((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_len" => {
                format!("u_sync_chan_i64_len((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_i64_destroy" => {
                format!("u_sync_chan_i64_destroy((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_new" => {
                format!("u_sync_chan_str_new((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_send" => {
                let ordered = self.emit_args_ordered(args);
                format!("u_sync_chan_str_send((int64_t)({}), {})", ordered[0], ordered[1])
            }
            "sync_chan_str_try_send" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_chan_str_try_send((int64_t)({}), {})",
                    ordered[0], ordered[1]
                )
            }
            "sync_chan_str_recv" => {
                format!("u_sync_chan_str_recv((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_try_recv" => {
                format!("u_sync_chan_str_try_recv((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_close" => {
                format!("u_sync_chan_str_close((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_is_closed" => {
                format!("u_sync_chan_str_is_closed((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_len" => {
                format!("u_sync_chan_str_len((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_chan_str_destroy" => {
                format!("u_sync_chan_str_destroy((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_atomic_i64_new" => {
                format!("u_sync_atomic_i64_new((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_atomic_i64_load" => {
                format!("u_sync_atomic_i64_load((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "sync_atomic_i64_store" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_atomic_i64_store((int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "sync_atomic_i64_fetch_add" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_atomic_i64_fetch_add((int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1]
                )
            }
            "sync_atomic_i64_compare_exchange" => {
                let ordered = self.emit_args_ordered(args);
                format!(
                    "u_sync_atomic_i64_compare_exchange((int64_t)({}), (int64_t)({}), (int64_t)({}))",
                    ordered[0], ordered[1], ordered[2]
                )
            }
            "sync_atomic_i64_destroy" => {
                format!("u_sync_atomic_i64_destroy((int64_t)({}))", self.emit_expr(&args[0]))
            }
            "vec_new" => {
                let inner_ty = match self.type_info.expr_types.get(&call_id) {
                    Some(Type::Vec(inner)) => (**inner).clone(),
                    _ => Type::I32,
                };
                format!("u_vec_new_{}()", mangle_type(&inner_ty))
            }
            "hashmap_new" => {
                let (k, v) = match self.type_info.expr_types.get(&call_id) {
                    Some(Type::HashMap(k, v)) => ((**k).clone(), (**v).clone()),
                    _ => (Type::OwnedStr, Type::I32),
                };
                format!("u_hm_new_{}_{}()", mangle_type(&k), mangle_type(&v))
            }
            "box_new" => {
                let inner_ty = match self.type_info.expr_types.get(&call_id) {
                    Some(Type::Box(inner)) => (**inner).clone(),
                    _ => Type::I32,
                };
                let m = mangle_type(&inner_ty);
                format!("u_box_new_{}({})", m, self.emit_expr(&args[0]))
            }
            _ => {
                let is_extern = self
                    .type_info
                    .functions
                    .get(callee)
                    .map(|f| f.is_extern)
                    .unwrap_or(false);
                let c_name = if is_extern {
                    callee.to_string()
                } else {
                    self.fn_c_name(callee)
                };
                let emitted_args = self.emit_args_ordered(args);
                format!("{}({})", c_name, emitted_args.join(", "))
            }
        }
    }

    fn emit_method_call(
        &mut self,
        node_id: NodeId,
        receiver: &Expression,
        args: &[Expression],
    ) -> String {
        let resolution = self.type_info.method_resolutions.get(&node_id).cloned();
        match resolution {
            Some(ResolvedMethod::Clone { inner_type }) => {
                let recv_ty = self
                    .type_info
                    .expr_types
                    .get(&receiver.id)
                    .cloned()
                    .unwrap_or(inner_type.clone());
                let r = self.emit_expr(receiver);
                if matches!(recv_ty, Type::Ref { .. }) {
                    self.emit_clone_from_ptr(&r, &inner_type)
                } else {
                    self.emit_clone_expr(&r, &inner_type)
                }
            }
            Some(ResolvedMethod::VecMethod {
                elem_type,
                method_name,
                ..
            }) => {
                let m = mangle_type(&elem_type);
                let vptr_raw = self.emit_vec_ptr(receiver);
                let has_side_effects = expr_may_have_side_effects(receiver)
                    || args.iter().any(expr_may_have_side_effects);
                let vptr = if !args.is_empty() && has_side_effects {
                    let recv_ty = self.type_info.expr_types.get(&receiver.id);
                    let ptr_ty = match recv_ty {
                        Some(rt @ (Type::Ref { .. } | Type::Box(_))) => self.type_to_c(rt),
                        _ => format!("u_vec_{}*", m),
                    };
                    let tmp = self.next_tmp("vec");
                    self.pre_stmts
                        .push(format!("{} {} = {};", ptr_ty, tmp, vptr_raw));
                    tmp
                } else {
                    vptr_raw
                };
                match method_name.as_str() {
                    "push" => {
                        let v = if has_side_effects {
                            self.emit_expr_hoisted(&args[0], "arg")
                        } else {
                            self.emit_expr(&args[0])
                        };
                        format!("u_vec_push_{}({}, {})", m, vptr, v)
                    }
                    "pop" => format!("u_vec_pop_{}({})", m, vptr),
                    "len" => format!("((int64_t)({})->len)", vptr),
                    "is_empty" => format!("(({})->len == 0)", vptr),
                    "clear" => format!("u_vec_clear_{}({})", m, vptr),
                    _ => "0".to_string(),
                }
            }
            Some(ResolvedMethod::HashMapMethod {
                key_type,
                val_type,
                method_name,
                ..
            }) => {
                let tag = format!("{}_{}", mangle_type(&key_type), mangle_type(&val_type));
                let mptr_raw = self.emit_vec_ptr(receiver);
                let has_side_effects = expr_may_have_side_effects(receiver)
                    || args.iter().any(expr_may_have_side_effects);
                let mptr = if !args.is_empty() && has_side_effects {
                    let recv_ty = self.type_info.expr_types.get(&receiver.id);
                    let ptr_ty = match recv_ty {
                        Some(rt @ (Type::Ref { .. } | Type::Box(_))) => self.type_to_c(rt),
                        _ => format!("u_hm_{}*", tag),
                    };
                    let tmp = self.next_tmp("hm");
                    self.pre_stmts
                        .push(format!("{} {} = {};", ptr_ty, tmp, mptr_raw));
                    tmp
                } else {
                    mptr_raw
                };
                let ordered = if has_side_effects && args.len() >= 2 {
                    args.iter()
                        .map(|a| self.emit_expr_hoisted(a, "arg"))
                        .collect()
                } else if has_side_effects && args.len() == 1 {
                    vec![self.emit_expr_hoisted(&args[0], "arg")]
                } else {
                    args.iter().map(|a| self.emit_expr(a)).collect()
                };
                match method_name.as_str() {
                    "insert" => format!("u_hm_insert_{}({}, {}, {})", tag, mptr, ordered[0], ordered[1]),
                    "contains_key" => format!("u_hm_contains_{}({}, {})", tag, mptr, ordered[0]),
                    "get_or" => format!("u_hm_get_or_{}({}, {}, {})", tag, mptr, ordered[0], ordered[1]),
                    "remove" => format!("u_hm_remove_{}({}, {})", tag, mptr, ordered[0]),
                    "len" => format!("((int64_t)({})->len)", mptr),
                    "clear" => format!("u_hm_clear_{}({})", tag, mptr),
                    "keys" => format!("u_hm_keys_{}({})", tag, mptr),
                    "entries" => format!("u_hm_entries_{}({})", tag, mptr),
                    _ => "0".to_string(),
                }
            }
            Some(ResolvedMethod::StructMethod {
                type_name,
                method_name,
                has_self,
                ..
            }) => {
                let has_side_effects = expr_may_have_side_effects(receiver)
                    || args.iter().any(expr_may_have_side_effects);
                let mut call_args = Vec::new();
                if has_self {
                    let recv_ty = self.type_info.expr_types.get(&receiver.id).cloned();
                    let r = self.emit_expr(receiver);
                    let ptr_expr = if matches!(recv_ty, Some(Type::Ref { .. } | Type::Box(_))) {
                        r
                    } else {
                        format!("(&({}))", r)
                    };
                    if !args.is_empty() && has_side_effects {
                        let ptr_ty = match &recv_ty {
                            Some(rt @ (Type::Ref { .. } | Type::Box(_))) => self.type_to_c(rt),
                            _ => format!("u_type_{}*", type_name),
                        };
                        let tmp = self.next_tmp("recv");
                        self.pre_stmts
                            .push(format!("{} {} = {};", ptr_ty, tmp, ptr_expr));
                        call_args.push(tmp);
                    } else {
                        call_args.push(ptr_expr);
                    }
                }
                if has_side_effects && (has_self || args.len() >= 2) {
                    for a in args {
                        call_args.push(self.emit_expr_hoisted(a, "arg"));
                    }
                } else {
                    for a in args {
                        call_args.push(self.emit_expr(a));
                    }
                }
                format!("u_method_{}__{}({})", type_name, method_name, call_args.join(", "))
            }
            Some(ResolvedMethod::ActorMethod {
                actor_name,
                method_name,
            }) => {
                let is_self_call = self.current_actor_name.as_deref() == Some(actor_name.as_str())
                    && matches!(receiver.kind, ExprKind::SelfValue);
                let has_side_effects = expr_may_have_side_effects(receiver)
                    || args.iter().any(expr_may_have_side_effects);
                let mut call_args = Vec::new();
                let r = self.emit_expr(receiver);
                if !args.is_empty() && has_side_effects {
                    let tmp = self.next_tmp("act");
                    self.pre_stmts
                        .push(format!("u_actor_{}* {} = {};", actor_name, tmp, r));
                    call_args.push(tmp);
                } else {
                    call_args.push(r);
                }
                if has_side_effects && !args.is_empty() {
                    for a in args {
                        call_args.push(self.emit_expr_hoisted(a, "arg"));
                    }
                } else {
                    for a in args {
                        call_args.push(self.emit_expr(a));
                    }
                }
                if is_self_call {
                    format!(
                        "u_actor_{}__{}_impl({})",
                        actor_name,
                        method_name,
                        call_args.join(", ")
                    )
                } else {
                    format!(
                        "u_actor_{}__{}({})",
                        actor_name,
                        method_name,
                        call_args.join(", ")
                    )
                }
            }
            Some(ResolvedMethod::FieldCall {
                field_name,
                fn_type,
            }) => {
                let recv_ty = self.type_info.expr_types.get(&receiver.id).cloned();
                let r = self.emit_expr(receiver);
                let is_ptr = matches!(
                    recv_ty,
                    Some(Type::Ref { .. } | Type::Box(_) | Type::ActorRef(_))
                ) || matches!(receiver.kind, ExprKind::SelfValue);
                let field_expr = if is_ptr {
                    format!("({})->{}", r, c_ident(&field_name))
                } else {
                    format!("({}).{}", r, c_ident(&field_name))
                };
                let fn_tmp = self.next_tmp("fn");
                self.pre_stmts.push(format!(
                    "{} = {};",
                    self.param_to_c(&fn_tmp, &fn_type),
                    field_expr
                ));
                let mut call_args = vec![format!("(const void*){}.env", fn_tmp)];
                call_args.extend(self.emit_args_ordered(args));
                format!("{}.call({})", fn_tmp, call_args.join(", "))
            }
            Some(ResolvedMethod::DynTraitMethod {
                trait_name,
                method_name,
                ..
            }) => {
                let recv = self.emit_expr(receiver);
                let dyn_tmp = self.next_tmp("dyn");
                self.pre_stmts
                    .push(format!("u_dyn_{} {} = {};", trait_name, dyn_tmp, recv));
                let mut call_args = vec![format!("{}.data", dyn_tmp)];
                call_args.extend(self.emit_args_ordered(args));
                format!(
                    "{}.vtable->{}({})",
                    dyn_tmp,
                    method_name,
                    call_args.join(", ")
                )
            }
            None => "0".to_string(),
        }
    }

    fn emit_vec_ptr(&mut self, receiver: &Expression) -> String {
        let recv_ty = self.type_info.expr_types.get(&receiver.id).cloned();
        let r = self.emit_expr(receiver);
        if matches!(recv_ty, Some(Type::Ref { .. } | Type::Box(_))) {
            r
        } else {
            format!("(&({}))", r)
        }
    }

    fn emit_clone_expr(&self, val_expr: &str, ty: &Type) -> String {
        match ty {
            Type::OwnedStr => format!("u_string_clone(&({}))", val_expr),
            Type::Box(inner) => format!("u_box_clone_{}(&({}))", mangle_type(inner), val_expr),
            Type::Vec(inner) => format!("u_vec_clone_{}(&({}))", mangle_type(inner), val_expr),
            Type::HashMap(k, v) => format!(
                "u_hm_clone_{}_{}(&({}))",
                mangle_type(k),
                mangle_type(v),
                val_expr
            ),
            Type::Named(name) => format!("u_clone_{}(&({}))", name, val_expr),
            Type::Tuple(_) => format!("u_tup_clone_{}(&({}))", mangle_type(ty), val_expr),
            _ => val_expr.to_string(),
        }
    }

    fn emit_clone_from_ptr(&self, ptr_expr: &str, ty: &Type) -> String {
        match ty {
            Type::OwnedStr => format!("u_string_clone({})", ptr_expr),
            Type::Box(inner) => format!("u_box_clone_{}({})", mangle_type(inner), ptr_expr),
            Type::Vec(inner) => format!("u_vec_clone_{}({})", mangle_type(inner), ptr_expr),
            Type::HashMap(k, v) => format!(
                "u_hm_clone_{}_{}({})",
                mangle_type(k),
                mangle_type(v),
                ptr_expr
            ),
            Type::Named(name) => format!("u_clone_{}({})", name, ptr_expr),
            Type::Tuple(_) => format!("u_tup_clone_{}({})", mangle_type(ty), ptr_expr),
            _ => format!("(*({}))", ptr_expr),
        }
    }

    fn emit_drop_call(&self, ptr_expr: &str, ty: &Type) -> String {
        match ty {
            Type::OwnedStr => format!("u_string_drop({});", ptr_expr),
            Type::Box(inner) => format!("u_box_drop_{}({});", mangle_type(inner), ptr_expr),
            Type::Vec(inner) => format!("u_vec_drop_{}({});", mangle_type(inner), ptr_expr),
            Type::HashMap(k, v) => format!(
                "u_hm_drop_{}_{}({});",
                mangle_type(k),
                mangle_type(v),
                ptr_expr
            ),
            Type::Future(inner) => format!("u_future_drop_{}({});", mangle_type(inner), ptr_expr),
            Type::Named(name) => format!("u_drop_{}({});", name, ptr_expr),
            Type::Tuple(_) => format!("u_tup_drop_{}({});", mangle_type(ty), ptr_expr),
            _ => format!("(void)({});", ptr_expr),
        }
    }

    fn emit_let_tuple_pattern(
        &mut self,
        pats: &[TuplePattern],
        elem_tys: &[Type],
        src_expr: &str,
        decl_id: NodeId,
    ) {
        for (i, (pat, elem_ty)) in pats.iter().zip(elem_tys.iter()).enumerate() {
            let field_expr = format!("{}.f{}", src_expr, i);
            match pat {
                TuplePattern::Wildcard => {
                    if self.type_info.type_needs_drop(elem_ty) {
                        let dcall = self.emit_drop_call(&format!("&{}", field_expr), elem_ty);
                        self.emit_line(&dcall);
                    }
                }
                TuplePattern::Ident { name, .. } => {
                    self.bind_var_decl(name, decl_id);
                    let cname = c_ident(name);
                    if self.current_sm_frame_vars.contains(name) {
                        self.emit_line(&format!("__sm->{} = {};", cname, field_expr));
                        if self.type_info.type_needs_drop(elem_ty) {
                            self.emit_sm_drop_flag_resets(name, &cname);
                        }
                    } else {
                        self.emit_line(&format!(
                            "{} = {};",
                            self.param_to_c(&cname, elem_ty),
                            field_expr
                        ));
                        self.emit_line(&format!("(void){};", cname));
                        if self.type_info.type_needs_drop(elem_ty) {
                            self.emit_drop_flag_decls(name, &cname, elem_ty);
                        }
                    }
                }
                TuplePattern::Tuple(inner) => {
                    let inner_tys: Vec<Type> = match elem_ty {
                        Type::Tuple(es) => es.clone(),
                        _ => vec![Type::I32; inner.len()],
                    };
                    self.emit_let_tuple_pattern(inner, &inner_tys, &field_expr, decl_id);
                }
            }
        }
    }

    fn emit_match_pattern_cond(&self, pat: &MatchPattern, scrut_expr: &str, ty: &Type) -> String {
        match pat {
            MatchPattern::Wildcard | MatchPattern::Ident(_) => "true".to_string(),
            MatchPattern::Literal(lit) => {
                let raw = emit_literal_match_cond_c(scrut_expr, ty, lit);
                strip_outer_parens(&raw).to_string()
            }
            MatchPattern::Tuple(pats) => {
                let elem_tys: Vec<Type> = match ty {
                    Type::Tuple(es) => es.clone(),
                    _ => Vec::new(),
                };
                let mut conds = Vec::new();
                for (i, (p, ety)) in pats.iter().zip(elem_tys.iter()).enumerate() {
                    let c = self.emit_match_pattern_cond(p, &format!("{}.f{}", scrut_expr, i), ety);
                    if c != "true" {
                        conds.push(c);
                    }
                }
                if conds.is_empty() {
                    "true".to_string()
                } else if conds.len() == 1 {
                    conds.pop().unwrap()
                } else {
                    conds
                        .into_iter()
                        .map(|c| format!("({})", c))
                        .collect::<Vec<_>>()
                        .join(" && ")
                }
            }
            MatchPattern::Variant { .. } => "false".to_string(),
        }
    }

    fn emit_match_pattern_bindings(
        &mut self,
        arm_id: NodeId,
        pat: &MatchPattern,
        scrut_expr: &str,
        ty: &Type,
        arm_drops: &mut Vec<(String, Type)>,
        out: &mut Vec<String>,
    ) {
        match pat {
            MatchPattern::Ident(name) => {
                if name == "_" {
                    return;
                }
                self.bind_var_decl(name, arm_id);
                let cname = c_ident(name);
                if self.type_info.type_needs_drop(ty) {
                    let clone_expr = self.emit_clone_from_ptr(&format!("&({})", scrut_expr), ty);
                    out.push(format!("{} = {};", self.param_to_c(&cname, ty), clone_expr));
                    out.push(format!("(void){};", cname));
                    out.push(format!("bool __drop_{0} = true; (void)__drop_{0};", cname));
                    if let Some(fields) = self.partial_moved_fields_for_decl(arm_id, name) {
                        for (field_key, _) in fields {
                            let flag = format!("__drop_{}_{}", cname, field_key);
                            out.push(format!("bool {0} = true; (void){0};", flag));
                        }
                    }
                    arm_drops.push((cname, ty.clone()));
                } else {
                    out.push(format!("{} = {};", self.param_to_c(&cname, ty), scrut_expr));
                    out.push(format!("(void){};", cname));
                }
            }
            MatchPattern::Tuple(pats) => {
                let elem_tys: Vec<Type> = match ty {
                    Type::Tuple(es) => es.clone(),
                    _ => Vec::new(),
                };
                for (i, (p, ety)) in pats.iter().zip(elem_tys.iter()).enumerate() {
                    self.emit_match_pattern_bindings(
                        arm_id,
                        p,
                        &format!("{}.f{}", scrut_expr, i),
                        ety,
                        arm_drops,
                        out,
                    );
                }
            }
            MatchPattern::Wildcard | MatchPattern::Literal(_) | MatchPattern::Variant { .. } => {}
        }
    }

    fn emit_arm_pattern_drops(
        &mut self,
        arm_drops: &[(String, Type)],
        block_drops: &[(String, Type)],
    ) {
        for (cname, ty) in arm_drops {
            if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                    self.emit_line(&line);
                }
            }
        }
    }

    fn emit_format_expr_into_buf(
        &mut self,
        expr_code: &str,
        ty: &Type,
        buf_var: &str,
        is_place: bool,
    ) {
        match ty {
            Type::I8 | Type::I16 | Type::I32 | Type::I64 => {
                self.pre_stmts.push(format!(
                    "u_strbuf_append_i64(&{}, (int64_t)({}));",
                    buf_var, expr_code
                ));
            }
            Type::U64 => {
                self.pre_stmts.push(format!(
                    "u_strbuf_append_u64(&{}, {});",
                    buf_var, expr_code
                ));
            }
            Type::U8 | Type::U16 | Type::U32 | Type::USize => {
                self.pre_stmts.push(format!(
                    "u_strbuf_append_u64(&{}, (uint64_t)({}));",
                    buf_var, expr_code
                ));
            }
            Type::Char => {
                self.pre_stmts
                    .push(format!("u_strbuf_append_char(&{}, {});", buf_var, expr_code));
            }
            Type::F32 | Type::F64 => {
                self.pre_stmts.push(format!(
                    "u_strbuf_append_f64(&{}, (double)({}));",
                    buf_var, expr_code
                ));
            }
            Type::Bool => {
                self.pre_stmts.push(format!(
                    "u_strbuf_append_cstr(&{}, ({}) ? \"true\" : \"false\");",
                    buf_var, expr_code
                ));
            }
            Type::Str => {
                self.pre_stmts
                    .push(format!("u_strbuf_append_cstr(&{}, {});", buf_var, expr_code));
            }
            Type::OwnedStr => {
                if is_place {
                    self.pre_stmts.push(format!(
                        "u_strbuf_append_str(&{}, &({}));",
                        buf_var, expr_code
                    ));
                } else {
                    let piece = self.next_tmp("fp");
                    self.pre_stmts
                        .push(format!("u_string_t {} = {};", piece, expr_code));
                    self.pre_stmts
                        .push(format!("u_strbuf_append_str(&{}, &{});", buf_var, piece));
                    self.pre_stmts.push(format!("u_string_drop(&{});", piece));
                }
            }
            Type::Ref { inner, .. } if **inner == Type::OwnedStr => {
                self.pre_stmts
                    .push(format!("u_strbuf_append_str(&{}, {});", buf_var, expr_code));
            }
            Type::Tuple(elems) => {
                let (base, drop_tmp) = if is_place {
                    (expr_code.to_string(), None)
                } else {
                    let tmp = self.next_tmp("ftup");
                    self.pre_stmts
                        .push(format!("{} = {};", self.param_to_c(&tmp, ty), expr_code));
                    let dt = if self.type_info.type_needs_drop(ty) {
                        Some(tmp.clone())
                    } else {
                        None
                    };
                    (tmp, dt)
                };
                self.pre_stmts
                    .push(format!("u_strbuf_append_bytes(&{}, \"(\", 1u);", buf_var));
                for (i, elem_ty) in elems.iter().enumerate() {
                    if i > 0 {
                        self.pre_stmts
                            .push(format!("u_strbuf_append_bytes(&{}, \", \", 2u);", buf_var));
                    }
                    let field_expr = format!("({}).f{}", base, i);
                    self.emit_format_expr_into_buf(&field_expr, elem_ty, buf_var, true);
                }
                if elems.len() == 1 {
                    self.pre_stmts
                        .push(format!("u_strbuf_append_bytes(&{}, \",\", 1u);", buf_var));
                }
                self.pre_stmts
                    .push(format!("u_strbuf_append_bytes(&{}, \")\", 1u);", buf_var));
                if let Some(tmp) = drop_tmp {
                    let dcall = self.emit_drop_call(&format!("&{}", tmp), ty);
                    self.pre_stmts.push(dcall);
                }
            }
            _ => {}
        }
    }

    // ==================== Type Mapping Helpers ====================

    fn type_to_c(&self, ty: &Type) -> String {
        match ty {
            Type::I8 => "int8_t".to_string(),
            Type::I16 => "int16_t".to_string(),
            Type::I32 => "int32_t".to_string(),
            Type::I64 => "int64_t".to_string(),
            Type::U8 => "uint8_t".to_string(),
            Type::U16 => "uint16_t".to_string(),
            Type::U32 => "uint32_t".to_string(),
            Type::U64 => "uint64_t".to_string(),
            Type::USize => "size_t".to_string(),
            Type::F32 => "float".to_string(),
            Type::F64 => "double".to_string(),
            Type::Bool => "bool".to_string(),
            Type::Char => "uint32_t".to_string(),
            Type::Void => "void".to_string(),
            Type::Str => "const char*".to_string(),
            Type::OwnedStr => "u_string_t".to_string(),
            Type::Ptr => "void*".to_string(),
            Type::Box(inner) => format!("{}*", self.type_to_c(inner)),
            Type::Vec(inner) => format!("u_vec_{}", mangle_type(inner)),
            Type::HashMap(k, v) => format!("u_hm_{}_{}", mangle_type(k), mangle_type(v)),
            Type::Future(inner) => format!("u_future_{}*", mangle_type(inner)),
            Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::DynTrait(_)) => {
                if let Type::DynTrait(tname) = inner.as_ref() {
                    format!("u_dyn_{}", tname)
                } else {
                    unreachable!()
                }
            }
            Type::DynTrait(tname) => format!("u_dyn_{}", tname),
            Type::Ref {
                mutable: false,
                inner,
            } => format!("{} const*", self.type_to_c(inner)),
            Type::Ref {
                mutable: true,
                inner,
            } => format!("{}*", self.type_to_c(inner)),
            Type::Named(name) => format!("u_type_{}", name),
            Type::Generic { name, .. } => format!("u_type_{}", name),
            Type::ActorRef(name) => format!("u_actor_{}*", name),
            Type::Function { .. } => format!("u_fn_{}", mangle_type(ty)),
            Type::Tuple(_) => format!("u_tup_{}", mangle_type(ty)),
        }
    }

    fn param_to_c(&self, name: &str, ty: &Type) -> String {
        format!("{} {}", self.type_to_c(ty), name)
    }

    fn emit_line_directive(&mut self, line: usize) {
        if line == 0 {
            return;
        }
        if let Some(ref path) = self.source_file {
            if self.last_emitted_line != line {
                let escaped = escape_c_string(path);
                self.out.push_str(&format!("#line {} \"{}\"\n", line, escaped));
                self.last_emitted_line = line;
            }
        }
    }

    fn emit_line(&mut self, line: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(line);
        self.out.push('\n');
    }
}

fn program_uses_time(program: &Program) -> bool {
    fn expr_uses_time(e: &Expression) -> bool {
        match &e.kind {
            ExprKind::Call { callee, args, .. } => {
                matches!(
                    callee.as_str(),
                    "time_now_ms" | "time_monotonic_ms" | "time_sleep_ms"
                )
                    || args.iter().any(expr_uses_time)
            }
            ExprKind::Binary { left, right, .. } => expr_uses_time(left) || expr_uses_time(right),
            ExprKind::Unary { operand, .. }
            | ExprKind::Borrow { operand, .. }
            | ExprKind::Await(operand)
            | ExprKind::Try(operand)
            | ExprKind::Cast { expr: operand, .. } => expr_uses_time(operand),
            ExprKind::MethodCall { receiver, args, .. } => {
                expr_uses_time(receiver) || args.iter().any(expr_uses_time)
            }
            ExprKind::FieldAccess { receiver, .. }
            | ExprKind::TupleIndex { receiver, .. } => expr_uses_time(receiver),
            ExprKind::Tuple(elems) => elems.iter().any(expr_uses_time),
            ExprKind::Index { target, index } => expr_uses_time(target) || expr_uses_time(index),
            ExprKind::StructInit { fields, .. } => fields.iter().any(|(_, v)| expr_uses_time(v)),
            ExprKind::EnumInit { payload, .. } => {
                payload.as_ref().map(|p| expr_uses_time(p)).unwrap_or(false)
            }
            ExprKind::Match { scrutinee, arms } => {
                expr_uses_time(scrutinee)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().map_or(false, expr_uses_time) || expr_uses_time(&a.value)
                    })
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => expr_uses_time(condition) || expr_uses_time(then_expr) || expr_uses_time(else_expr),
            ExprKind::Block { stmts, tail } => stmts_use_time(stmts) || expr_uses_time(tail),
            ExprKind::CallExpr { callee, args } => {
                expr_uses_time(callee) || args.iter().any(expr_uses_time)
            }
            ExprKind::Closure { body, .. } => expr_uses_time(body),
            ExprKind::FormatString { parts } => parts.iter().any(|p| match p {
                FormatPart::Literal(_) => false,
                FormatPart::Expr(inner) => expr_uses_time(inner),
            }),
            _ => false,
        }
    }
    fn stmts_use_time(stmts: &[Statement]) -> bool {
        for s in stmts {
            let hit = match &s.kind {
                StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                    expr_uses_time(value)
                }
                StmtKind::Assign { target, value } => {
                    expr_uses_time(target) || expr_uses_time(value)
                }
                StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    expr_uses_time(condition)
                        || stmts_use_time(then_branch)
                        || else_branch
                            .as_ref()
                            .map(|b| stmts_use_time(b))
                            .unwrap_or(false)
                }
                StmtKind::Match { scrutinee, arms } => {
                    expr_uses_time(scrutinee)
                        || arms.iter().any(|a| {
                            a.guard.as_ref().map_or(false, expr_uses_time)
                                || stmts_use_time(&a.body)
                        })
                }
                StmtKind::While { condition, body } => {
                    expr_uses_time(condition) || stmts_use_time(body)
                }
                StmtKind::ForRange {
                    start, end, body, ..
                } => expr_uses_time(start) || expr_uses_time(end) || stmts_use_time(body),
                StmtKind::ForEach { iterable, body, .. } => {
                    expr_uses_time(iterable) || stmts_use_time(body)
                }
                StmtKind::Return(opt) => opt.as_ref().map(expr_uses_time).unwrap_or(false),
                StmtKind::Unsafe(body) => stmts_use_time(body),
                StmtKind::Expr(e) => expr_uses_time(e),
                StmtKind::Break | StmtKind::Continue => false,
            };
            if hit {
                return true;
            }
        }
        false
    }
    for decl in &program.declarations {
        match decl {
            Declaration::Function(f) if stmts_use_time(&f.body) => return true,
            Declaration::Impl(imp) if imp.methods.iter().any(|m| stmts_use_time(&m.body)) => {
                return true;
            }
            Declaration::Actor(a)
                if a.state_vars.iter().any(|sv| expr_uses_time(&sv.initializer))
                    || a.methods.iter().any(|m| stmts_use_time(&m.body)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

pub fn program_uses_net(program: &Program) -> bool {
    fn is_net_callee(callee: &str) -> bool {
        callee.starts_with("net_tcp_")
            || callee.starts_with("net_udp_")
            || callee == "net_dns_resolve"
    }
    program_uses_callee(program, is_net_callee)
}

fn program_uses_fs_os(program: &Program) -> bool {
    fn is_fs_os_callee(callee: &str) -> bool {
        matches!(
            callee,
            "fs_create_dir_raw"
                | "fs_remove_dir_raw"
                | "fs_read_dir_raw"
                | "fs_rename_raw"
                | "fs_is_dir_raw"
                | "fs_is_file_raw"
                | "fs_file_size_raw"
        )
    }
    program_uses_callee(program, is_fs_os_callee)
}

fn program_uses_crypto_rand(program: &Program) -> bool {
    fn is_crypto_rand_callee(callee: &str) -> bool {
        callee == "crypto_random_bytes_raw"
    }
    program_uses_callee(program, is_crypto_rand_callee)
}

pub fn program_uses_sync(program: &Program) -> bool {
    fn is_sync_callee(callee: &str) -> bool {
        callee.starts_with("sync_mutex_")
            || callee.starts_with("sync_rwlock_")
            || callee.starts_with("sync_chan_i64_")
            || callee.starts_with("sync_chan_str_")
            || callee.starts_with("sync_atomic_i64_")
    }
    program_uses_callee(program, is_sync_callee)
}

fn program_uses_callee(program: &Program, pred: fn(&str) -> bool) -> bool {
    fn expr_uses_net(e: &Expression, pred: fn(&str) -> bool) -> bool {
        match &e.kind {
            ExprKind::Call { callee, args, .. } => {
                pred(callee) || args.iter().any(|a| expr_uses_net(a, pred))
            }
            ExprKind::Binary { left, right, .. } => {
                expr_uses_net(left, pred) || expr_uses_net(right, pred)
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::Borrow { operand, .. }
            | ExprKind::Await(operand)
            | ExprKind::Try(operand)
            | ExprKind::Cast { expr: operand, .. } => expr_uses_net(operand, pred),
            ExprKind::MethodCall { receiver, args, .. } => {
                expr_uses_net(receiver, pred) || args.iter().any(|a| expr_uses_net(a, pred))
            }
            ExprKind::FieldAccess { receiver, .. }
            | ExprKind::TupleIndex { receiver, .. } => expr_uses_net(receiver, pred),
            ExprKind::Tuple(elems) => elems.iter().any(|a| expr_uses_net(a, pred)),
            ExprKind::Index { target, index } => {
                expr_uses_net(target, pred) || expr_uses_net(index, pred)
            }
            ExprKind::StructInit { fields, .. } => {
                fields.iter().any(|(_, v)| expr_uses_net(v, pred))
            }
            ExprKind::EnumInit { payload, .. } => payload
                .as_ref()
                .map(|p| expr_uses_net(p, pred))
                .unwrap_or(false),
            ExprKind::Match { scrutinee, arms } => {
                expr_uses_net(scrutinee, pred)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().map_or(false, |g| expr_uses_net(g, pred))
                            || expr_uses_net(&a.value, pred)
                    })
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                expr_uses_net(condition, pred)
                    || expr_uses_net(then_expr, pred)
                    || expr_uses_net(else_expr, pred)
            }
            ExprKind::Block { stmts, tail } => {
                stmts_use_net(stmts, pred) || expr_uses_net(tail, pred)
            }
            ExprKind::CallExpr { callee, args } => {
                expr_uses_net(callee, pred) || args.iter().any(|a| expr_uses_net(a, pred))
            }
            ExprKind::Closure { body, .. } => expr_uses_net(body, pred),
            ExprKind::FormatString { parts } => parts.iter().any(|p| match p {
                FormatPart::Literal(_) => false,
                FormatPart::Expr(inner) => expr_uses_net(inner, pred),
            }),
            _ => false,
        }
    }
    fn stmts_use_net(stmts: &[Statement], pred: fn(&str) -> bool) -> bool {
        for s in stmts {
            let hit = match &s.kind {
                StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                    expr_uses_net(value, pred)
                }
                StmtKind::Assign { target, value } => {
                    expr_uses_net(target, pred) || expr_uses_net(value, pred)
                }
                StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    expr_uses_net(condition, pred)
                        || stmts_use_net(then_branch, pred)
                        || else_branch
                            .as_ref()
                            .map(|b| stmts_use_net(b, pred))
                            .unwrap_or(false)
                }
                StmtKind::Match { scrutinee, arms } => {
                    expr_uses_net(scrutinee, pred)
                        || arms.iter().any(|a| {
                            a.guard.as_ref().map_or(false, |g| expr_uses_net(g, pred))
                                || stmts_use_net(&a.body, pred)
                        })
                }
                StmtKind::While { condition, body } => {
                    expr_uses_net(condition, pred) || stmts_use_net(body, pred)
                }
                StmtKind::ForRange {
                    start, end, body, ..
                } => {
                    expr_uses_net(start, pred)
                        || expr_uses_net(end, pred)
                        || stmts_use_net(body, pred)
                }
                StmtKind::ForEach { iterable, body, .. } => {
                    expr_uses_net(iterable, pred) || stmts_use_net(body, pred)
                }
                StmtKind::Return(opt) => opt.as_ref().map(|e| expr_uses_net(e, pred)).unwrap_or(false),
                StmtKind::Unsafe(body) => stmts_use_net(body, pred),
                StmtKind::Expr(e) => expr_uses_net(e, pred),
                StmtKind::Break | StmtKind::Continue => false,
            };
            if hit {
                return true;
            }
        }
        false
    }
    for decl in &program.declarations {
        match decl {
            Declaration::Function(f) if stmts_use_net(&f.body, pred) => return true,
            Declaration::Impl(imp) if imp.methods.iter().any(|m| stmts_use_net(&m.body, pred)) => {
                return true;
            }
            Declaration::Actor(a)
                if a.state_vars.iter().any(|sv| expr_uses_net(&sv.initializer, pred))
                    || a.methods.iter().any(|m| stmts_use_net(&m.body, pred)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn program_uses_gui_state(program: &Program) -> bool {
    fn expr_uses_gui_state(e: &Expression) -> bool {
        match &e.kind {
            ExprKind::Call { callee, args, .. } => {
                matches!(
                    callee.as_str(),
                    "ui_get_state"
                        | "ui_set_state"
                        | "ui_get_textfield"
                        | "ui_set_textfield"
                        | "ui_set_textfield_readonly"
                        | "ui_on_change"
                ) || args.iter().any(expr_uses_gui_state)
            }
            ExprKind::Binary { left, right, .. } => {
                expr_uses_gui_state(left) || expr_uses_gui_state(right)
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::Borrow { operand, .. }
            | ExprKind::Await(operand)
            | ExprKind::Try(operand)
            | ExprKind::Cast { expr: operand, .. } => expr_uses_gui_state(operand),
            ExprKind::MethodCall { receiver, args, .. } => {
                expr_uses_gui_state(receiver) || args.iter().any(expr_uses_gui_state)
            }
            ExprKind::FieldAccess { receiver, .. }
            | ExprKind::TupleIndex { receiver, .. } => expr_uses_gui_state(receiver),
            ExprKind::Tuple(elems) => elems.iter().any(expr_uses_gui_state),
            ExprKind::Index { target, index } => {
                expr_uses_gui_state(target) || expr_uses_gui_state(index)
            }
            ExprKind::StructInit { fields, .. } => {
                fields.iter().any(|(_, v)| expr_uses_gui_state(v))
            }
            ExprKind::EnumInit { payload, .. } => payload
                .as_ref()
                .map(|p| expr_uses_gui_state(p))
                .unwrap_or(false),
            ExprKind::Match { scrutinee, arms } => {
                expr_uses_gui_state(scrutinee)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().map_or(false, expr_uses_gui_state)
                            || expr_uses_gui_state(&a.value)
                    })
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                expr_uses_gui_state(condition)
                    || expr_uses_gui_state(then_expr)
                    || expr_uses_gui_state(else_expr)
            }
            ExprKind::Block { stmts, tail } => {
                stmts_use_gui_state(stmts) || expr_uses_gui_state(tail)
            }
            ExprKind::CallExpr { callee, args } => {
                expr_uses_gui_state(callee) || args.iter().any(expr_uses_gui_state)
            }
            ExprKind::Closure { body, .. } => expr_uses_gui_state(body),
            ExprKind::FormatString { parts } => parts.iter().any(|p| match p {
                FormatPart::Literal(_) => false,
                FormatPart::Expr(inner) => expr_uses_gui_state(inner),
            }),
            _ => false,
        }
    }
    fn stmts_use_gui_state(stmts: &[Statement]) -> bool {
        for s in stmts {
            let hit = match &s.kind {
                StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                    expr_uses_gui_state(value)
                }
                StmtKind::Assign { target, value } => {
                    expr_uses_gui_state(target) || expr_uses_gui_state(value)
                }
                StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    expr_uses_gui_state(condition)
                        || stmts_use_gui_state(then_branch)
                        || else_branch
                            .as_ref()
                            .map(|b| stmts_use_gui_state(b))
                            .unwrap_or(false)
                }
                StmtKind::Match { scrutinee, arms } => {
                    expr_uses_gui_state(scrutinee)
                        || arms.iter().any(|a| {
                            a.guard.as_ref().map_or(false, expr_uses_gui_state)
                                || stmts_use_gui_state(&a.body)
                        })
                }
                StmtKind::While { condition, body } => {
                    expr_uses_gui_state(condition) || stmts_use_gui_state(body)
                }
                StmtKind::ForRange {
                    start, end, body, ..
                } => {
                    expr_uses_gui_state(start)
                        || expr_uses_gui_state(end)
                        || stmts_use_gui_state(body)
                }
                StmtKind::ForEach { iterable, body, .. } => {
                    expr_uses_gui_state(iterable) || stmts_use_gui_state(body)
                }
                StmtKind::Return(opt) => opt.as_ref().map(expr_uses_gui_state).unwrap_or(false),
                StmtKind::Unsafe(body) => stmts_use_gui_state(body),
                StmtKind::Expr(e) => expr_uses_gui_state(e),
                StmtKind::Break | StmtKind::Continue => false,
            };
            if hit {
                return true;
            }
        }
        false
    }
    for decl in &program.declarations {
        match decl {
            Declaration::Function(f) if stmts_use_gui_state(&f.body) => return true,
            Declaration::Impl(imp) if imp.methods.iter().any(|m| stmts_use_gui_state(&m.body)) => {
                return true;
            }
            Declaration::Actor(a)
                if a.state_vars
                    .iter()
                    .any(|sv| expr_uses_gui_state(&sv.initializer))
                    || a.methods.iter().any(|m| stmts_use_gui_state(&m.body)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Compute the C99 symbol name for a top-level U function declaration.
fn c_fn_symbol_name(f: &FunctionDecl) -> String {
    if (f.is_export || f.is_no_mangle) && f.name != "main" {
        f.export_name.as_deref().unwrap_or(&f.name).to_string()
    } else {
        format!("u_fn_{}", f.name)
    }
}

/// Escape C99 reserved keywords so valid U identifiers like `default` or `union` compile cleanly.
/// Note: top-level `u_fn_*` symbols intentionally remain unmangled for WASM/C export compatibility
/// (e.g., `wasm_exports.c` and C ABI callbacks). Double-underscore (`__`) mangling is not applied
/// here because `FieldAccess` emits raw field names alongside `c_ident` in `StructInit`.
fn c_ident(name: &str) -> String {
    match name {
        "auto" | "case" | "char" | "const" | "default" | "do" | "double" | "enum" | "extern"
        | "float" | "goto" | "inline" | "int" | "long" | "register" | "restrict" | "short"
        | "signed" | "sizeof" | "static" | "struct" | "switch" | "typedef" | "union"
        | "unsigned" | "void" | "volatile" => format!("u_kw_{}", name),
        other => other.to_string(),
    }
}

/// Returns true if evaluating `expr` may produce observable side effects or emit `pre_stmts`,
/// requiring left-to-right hoisting to avoid C99 unspecified evaluation order.
fn expr_may_have_side_effects(expr: &Expression) -> bool {
    match &expr.kind {
        ExprKind::Call { .. }
        | ExprKind::CallExpr { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Spawn { .. }
        | ExprKind::Await(_)
        | ExprKind::Try(_)
        | ExprKind::Block { .. }
        | ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::FormatString { .. } => true,
        ExprKind::Binary { left, right, .. } => {
            expr_may_have_side_effects(left) || expr_may_have_side_effects(right)
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Cast { expr: operand, .. }
        | ExprKind::FieldAccess {
            receiver: operand, ..
        }
        | ExprKind::TupleIndex {
            receiver: operand, ..
        } => expr_may_have_side_effects(operand),
        ExprKind::Index { target, index } => {
            expr_may_have_side_effects(target) || expr_may_have_side_effects(index)
        }
        ExprKind::StructInit { fields, .. } => {
            fields.iter().any(|(_, v)| expr_may_have_side_effects(v))
        }
        ExprKind::EnumInit { payload, .. } => payload
            .as_deref()
            .map(expr_may_have_side_effects)
            .unwrap_or(false),
        ExprKind::Tuple(elems) => elems.iter().any(expr_may_have_side_effects),
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Closure { .. } => false,
    }
}

fn is_place_expr(expr: &Expression) -> bool {
    matches!(
        expr.kind,
        ExprKind::Ident(_)
            | ExprKind::FieldAccess { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref,
                ..
            }
            | ExprKind::SelfValue
    )
}

fn mangle_type(ty: &Type) -> String {
    match ty {
        Type::I8 => "i8".to_string(),
        Type::I16 => "i16".to_string(),
        Type::I32 => "i32".to_string(),
        Type::I64 => "i64".to_string(),
        Type::U8 => "u8".to_string(),
        Type::U16 => "u16".to_string(),
        Type::U32 => "u32".to_string(),
        Type::U64 => "u64".to_string(),
        Type::USize => "usize".to_string(),
        Type::F32 => "f32".to_string(),
        Type::F64 => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::Char => "char".to_string(),
        Type::Void => "void".to_string(),
        Type::Str => "str".to_string(),
        Type::OwnedStr => "String".to_string(),
        Type::Ptr => "ptr".to_string(),
        Type::Box(inner) => format!("Box_{}", mangle_type(inner)),
        Type::Vec(inner) => format!("Vec_{}", mangle_type(inner)),
        Type::HashMap(k, v) => format!("HM_{}_{}", mangle_type(k), mangle_type(v)),
        Type::Future(inner) => format!("Future_{}", mangle_type(inner)),
        Type::DynTrait(n) => format!("dyn_{}", n),
        Type::Ref { mutable: false, inner } => format!("ref_{}", mangle_type(inner)),
        Type::Ref { mutable: true, inner } => format!("mutref_{}", mangle_type(inner)),
        Type::Named(n) => format!("t_{}", n),
        Type::Generic { name, .. } => format!("t_{}", name),
        Type::ActorRef(n) => format!("a_{}", n),
        Type::Function { params, ret } => {
            let ps: Vec<String> = if params.is_empty() {
                vec!["void".to_string()]
            } else {
                params.iter().map(mangle_type).collect()
            };
            format!("fn{}_{}__to__{}", params.len(), ps.join("_"), mangle_type(ret))
        }
        Type::Tuple(elems) => format!(
            "Tuple_{}_{}",
            elems.len(),
            elems.iter().map(mangle_type).collect::<Vec<_>>().join("_")
        ),
    }
}

pub(crate) fn collect_closures_in_program<'a>(program: &'a Program, out: &mut Vec<&'a Expression>) {
    for decl in &program.declarations {
        match decl {
            Declaration::Const(c) => collect_closures_in_expr(&c.value, out),
            Declaration::Function(f) => collect_closures_in_stmts(&f.body, out),
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    collect_closures_in_stmts(&m.body, out);
                }
            }
            Declaration::Actor(a) => {
                for sv in &a.state_vars {
                    collect_closures_in_expr(&sv.initializer, out);
                }
                for m in &a.methods {
                    collect_closures_in_stmts(&m.body, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_closures_in_stmts<'a>(stmts: &'a [Statement], out: &mut Vec<&'a Expression>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                collect_closures_in_expr(value, out)
            }
            StmtKind::Assign { target, value } => {
                collect_closures_in_expr(target, out);
                collect_closures_in_expr(value, out);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                collect_closures_in_expr(condition, out);
                collect_closures_in_stmts(then_branch, out);
                if let Some(eb) = else_branch {
                    collect_closures_in_stmts(eb, out);
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                collect_closures_in_expr(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_closures_in_expr(g, out);
                    }
                    collect_closures_in_stmts(&arm.body, out);
                }
            }
            StmtKind::While { condition, body } => {
                collect_closures_in_expr(condition, out);
                collect_closures_in_stmts(body, out);
            }
            StmtKind::ForRange {
                start, end, body, ..
            } => {
                collect_closures_in_expr(start, out);
                collect_closures_in_expr(end, out);
                collect_closures_in_stmts(body, out);
            }
            StmtKind::ForEach { iterable, body, .. } => {
                collect_closures_in_expr(iterable, out);
                collect_closures_in_stmts(body, out);
            }
            StmtKind::Return(opt) => {
                if let Some(e) = opt {
                    collect_closures_in_expr(e, out);
                }
            }
            StmtKind::Unsafe(body) => collect_closures_in_stmts(body, out),
            StmtKind::Expr(e) => collect_closures_in_expr(e, out),
            StmtKind::Break | StmtKind::Continue => {}
        }
    }
}

fn collect_closures_in_expr<'a>(expr: &'a Expression, out: &mut Vec<&'a Expression>) {
    match &expr.kind {
        ExprKind::Closure { body, .. } => {
            out.push(expr);
            collect_closures_in_expr(body, out);
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                collect_closures_in_expr(a, out);
            }
        }
        ExprKind::CallExpr { callee, args } => {
            collect_closures_in_expr(callee, out);
            for a in args {
                collect_closures_in_expr(a, out);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_closures_in_expr(receiver, out);
            for a in args {
                collect_closures_in_expr(a, out);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            collect_closures_in_expr(left, out);
            collect_closures_in_expr(right, out);
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Await(operand)
        | ExprKind::Try(operand)
        | ExprKind::Cast { expr: operand, .. } => collect_closures_in_expr(operand, out),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => collect_closures_in_expr(receiver, out),
        ExprKind::Tuple(elems) => {
            for e in elems {
                collect_closures_in_expr(e, out);
            }
        }
        ExprKind::Index { target, index } => {
            collect_closures_in_expr(target, out);
            collect_closures_in_expr(index, out);
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_closures_in_expr(v, out);
            }
        }
        ExprKind::EnumInit { payload, .. } => {
            if let Some(p) = payload {
                collect_closures_in_expr(p, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_closures_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_closures_in_expr(g, out);
                }
                collect_closures_in_expr(&arm.value, out);
            }
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_closures_in_expr(condition, out);
            collect_closures_in_expr(then_expr, out);
            collect_closures_in_expr(else_expr, out);
        }
        ExprKind::Block { stmts, tail } => {
            collect_closures_in_stmts(stmts, out);
            collect_closures_in_expr(tail, out);
        }
        ExprKind::FormatString { parts } => {
            for p in parts {
                if let FormatPart::Expr(inner) = p {
                    collect_closures_in_expr(inner, out);
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. } => {}
    }
}

#[derive(Debug, Clone)]
pub(crate) enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
}

impl ConstVal {
    pub(crate) fn to_c_literal(&self, target_ty: &Type) -> String {
        match self {
            ConstVal::Int(n) => match target_ty {
                Type::I64 => format!("{}LL", n),
                Type::U32 => {
                    if *n >= 0 && *n <= u32::MAX as i64 {
                        format!("{}u", n)
                    } else {
                        format!("((uint32_t)({}LL))", n)
                    }
                }
                Type::U64 => {
                    if *n >= 0 {
                        format!("UINT64_C({})", n)
                    } else if *n == i64::MIN {
                        "((uint64_t)(-9223372036854775807LL - 1LL))".to_string()
                    } else {
                        format!("((uint64_t)({}LL))", n)
                    }
                }
                Type::USize => {
                    if *n >= 0 {
                        format!("((size_t){}ULL)", n)
                    } else {
                        format!("((size_t)({}LL))", n)
                    }
                }
                Type::F32 => format!("{}.0f", n),
                Type::F64 => format!("{}.0", n),
                _ => format!("{}", n),
            },
            ConstVal::Float(f) => {
                let s = format!("{}", f);
                let base = if s.contains('.') || s.contains('e') || s.contains('E') {
                    s
                } else {
                    format!("{}.0", s)
                };
                if matches!(target_ty, Type::F32) {
                    format!("{}f", base)
                } else {
                    base
                }
            }
            ConstVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            ConstVal::Char(c) => format!("UINT32_C({})", *c as u32),
            ConstVal::Str(s) => format!("\"{}\"", escape_c_string(s)),
        }
    }
}

pub(crate) fn eval_const_expr(expr: &Expression, env: &HashMap<String, ConstVal>) -> Option<ConstVal> {
    match &expr.kind {
        ExprKind::Literal(Literal::Int(n)) => Some(ConstVal::Int(*n)),
        ExprKind::Literal(Literal::Float(f)) => Some(ConstVal::Float(*f)),
        ExprKind::Literal(Literal::Bool(b)) => Some(ConstVal::Bool(*b)),
        ExprKind::Literal(Literal::Char(c)) => Some(ConstVal::Char(*c)),
        ExprKind::Literal(Literal::Str(s)) => Some(ConstVal::Str(s.clone())),
        ExprKind::Ident(name) => env.get(name).cloned(),
        ExprKind::Unary { op, operand } => match (op, eval_const_expr(operand, env)?) {
            (UnaryOp::Neg, ConstVal::Int(n)) => n.checked_neg().map(ConstVal::Int),
            (UnaryOp::Neg, ConstVal::Float(f)) => Some(ConstVal::Float(-f)),
            (UnaryOp::Not, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
            (UnaryOp::BitNot, ConstVal::Int(n)) => Some(ConstVal::Int(!n)),
            _ => None,
        },
        ExprKind::Cast { expr: inner, ty } => match (eval_const_expr(inner, env)?, ty) {
            (ConstVal::Int(n), Type::I8) => Some(ConstVal::Int((n as i8) as i64)),
            (ConstVal::Int(n), Type::I16) => Some(ConstVal::Int((n as i16) as i64)),
            (ConstVal::Int(n), Type::I32) => Some(ConstVal::Int((n as i32) as i64)),
            (ConstVal::Int(n), Type::I64) => Some(ConstVal::Int(n)),
            (ConstVal::Int(n), Type::U8) => Some(ConstVal::Int((n as u8) as i64)),
            (ConstVal::Int(n), Type::U16) => Some(ConstVal::Int((n as u16) as i64)),
            (ConstVal::Int(n), Type::U32) => Some(ConstVal::Int((n as u32) as i64)),
            (ConstVal::Int(n), Type::U64) => Some(ConstVal::Int(n)),
            (ConstVal::Int(n), Type::USize) => Some(ConstVal::Int((n as usize) as i64)),
            (ConstVal::Int(n), Type::Char) => char::from_u32(n as u32).map(ConstVal::Char),
            (ConstVal::Int(n), Type::F32) => Some(ConstVal::Float((n as f32) as f64)),
            (ConstVal::Int(n), Type::F64) => Some(ConstVal::Float(n as f64)),
            (ConstVal::Float(f), Type::I8) => Some(ConstVal::Int((f as i8) as i64)),
            (ConstVal::Float(f), Type::I16) => Some(ConstVal::Int((f as i16) as i64)),
            (ConstVal::Float(f), Type::I32) => Some(ConstVal::Int((f as i32) as i64)),
            (ConstVal::Float(f), Type::I64) => Some(ConstVal::Int(f as i64)),
            (ConstVal::Float(f), Type::U8) => Some(ConstVal::Int((f as u8) as i64)),
            (ConstVal::Float(f), Type::U16) => Some(ConstVal::Int((f as u16) as i64)),
            (ConstVal::Float(f), Type::U32) => Some(ConstVal::Int((f as u32) as i64)),
            (ConstVal::Float(f), Type::U64) => Some(ConstVal::Int((f as u64) as i64)),
            (ConstVal::Float(f), Type::USize) => Some(ConstVal::Int((f as usize) as i64)),
            (ConstVal::Float(f), Type::F32) => Some(ConstVal::Float((f as f32) as f64)),
            (ConstVal::Float(f), Type::F64) => Some(ConstVal::Float(f)),
            (
                ConstVal::Char(c),
                Type::I8
                | Type::I16
                | Type::I32
                | Type::I64
                | Type::U8
                | Type::U16
                | Type::U32
                | Type::U64
                | Type::USize,
            ) => Some(ConstVal::Int((c as u32) as i64)),
            (
                ConstVal::Bool(b),
                Type::I8
                | Type::I16
                | Type::I32
                | Type::I64
                | Type::U8
                | Type::U16
                | Type::U32
                | Type::U64
                | Type::USize,
            ) => Some(ConstVal::Int(if b { 1 } else { 0 })),
            (v, _) => Some(v),
        },
        ExprKind::Binary { left, op, right } => {
            let l = eval_const_expr(left, env)?;
            let r = eval_const_expr(right, env)?;
            match (l, r, op) {
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Add) => a.checked_add(b).map(ConstVal::Int),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Sub) => a.checked_sub(b).map(ConstVal::Int),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Mul) => a.checked_mul(b).map(ConstVal::Int),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Div) if b != 0 => a.checked_div(b).map(ConstVal::Int),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Mod) if b != 0 => a.checked_rem(b).map(ConstVal::Int),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::BitAnd) => Some(ConstVal::Int(a & b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::BitOr) => Some(ConstVal::Int(a | b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::BitXor) => Some(ConstVal::Int(a ^ b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Shl) if (0..64).contains(&b) => {
                    a.checked_shl(b as u32).map(ConstVal::Int)
                }
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Shr) if (0..64).contains(&b) => {
                    a.checked_shr(b as u32).map(ConstVal::Int)
                }
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Eq) => Some(ConstVal::Bool(a == b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Ne) => Some(ConstVal::Bool(a != b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Lt) => Some(ConstVal::Bool(a < b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Le) => Some(ConstVal::Bool(a <= b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Gt) => Some(ConstVal::Bool(a > b)),
                (ConstVal::Int(a), ConstVal::Int(b), BinaryOp::Ge) => Some(ConstVal::Bool(a >= b)),
                (ConstVal::Float(a), ConstVal::Float(b), BinaryOp::Add) => Some(ConstVal::Float(a + b)),
                (ConstVal::Float(a), ConstVal::Float(b), BinaryOp::Sub) => Some(ConstVal::Float(a - b)),
                (ConstVal::Float(a), ConstVal::Float(b), BinaryOp::Mul) => Some(ConstVal::Float(a * b)),
                (ConstVal::Float(a), ConstVal::Float(b), BinaryOp::Div) if b != 0.0 => Some(ConstVal::Float(a / b)),
                (ConstVal::Bool(a), ConstVal::Bool(b), BinaryOp::And) => Some(ConstVal::Bool(a && b)),
                (ConstVal::Bool(a), ConstVal::Bool(b), BinaryOp::Or) => Some(ConstVal::Bool(a || b)),
                (ConstVal::Bool(a), ConstVal::Bool(b), BinaryOp::Eq) => Some(ConstVal::Bool(a == b)),
                (ConstVal::Bool(a), ConstVal::Bool(b), BinaryOp::Ne) => Some(ConstVal::Bool(a != b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Eq) => Some(ConstVal::Bool(a == b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Ne) => Some(ConstVal::Bool(a != b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Lt) => Some(ConstVal::Bool(a < b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Le) => Some(ConstVal::Bool(a <= b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Gt) => Some(ConstVal::Bool(a > b)),
                (ConstVal::Char(a), ConstVal::Char(b), BinaryOp::Ge) => Some(ConstVal::Bool(a >= b)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else {
            return s;
        };
        let mut depth = 0i32;
        let mut balanced = true;
        let mut in_quote: Option<char> = None;
        let mut escaped = false;
        for ch in inner.chars() {
            if let Some(q) = in_quote {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    in_quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        balanced = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if balanced && depth == 0 && in_quote.is_none() {
            s = inner;
        } else {
            return s;
        }
    }
}

fn emit_literal_match_cond_c(mtmp: &str, scr_ty: &Type, lit: &Literal) -> String {
    match (scr_ty, lit) {
        (Type::I8 | Type::I16, Literal::Int(n)) => format!("({} == {})", mtmp, n),
        (Type::I32, Literal::Int(n)) => {
            if *n == i32::MIN as i64 {
                format!("({} == (-2147483647 - 1))", mtmp)
            } else {
                format!("({} == {})", mtmp, n)
            }
        }
        (Type::I64, Literal::Int(n)) => {
            if *n == i64::MIN {
                format!("({} == (-9223372036854775807LL - 1LL))", mtmp)
            } else {
                format!("({} == {}LL)", mtmp, n)
            }
        }
        (Type::U8 | Type::U16, Literal::Int(n)) => format!("({} == {}u)", mtmp, n),
        (Type::U32, Literal::Int(n)) => {
            if *n >= 0 && *n <= u32::MAX as i64 {
                format!("({} == {}u)", mtmp, n)
            } else {
                format!("({} == (uint32_t)({}LL))", mtmp, n)
            }
        }
        (Type::U64, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == UINT64_C({}))", mtmp, n)
            } else if *n == i64::MIN {
                format!("({} == (uint64_t)(-9223372036854775807LL - 1LL))", mtmp)
            } else {
                format!("({} == (uint64_t)({}LL))", mtmp, n)
            }
        }
        (Type::USize, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == (size_t){}ULL)", mtmp, n)
            } else {
                format!("({} == (size_t)({}LL))", mtmp, n)
            }
        }
        (Type::Bool, Literal::Bool(b)) => {
            format!("({} == {})", mtmp, if *b { "true" } else { "false" })
        }
        (Type::Char, Literal::Char(c)) => {
            format!("({} == UINT32_C({}))", mtmp, *c as u32)
        }
        (Type::Str, Literal::Str(s)) => {
            format!(
                "({0} != NULL && strcmp({0}, \"{1}\") == 0)",
                mtmp,
                escape_c_string(s)
            )
        }
        (Type::OwnedStr, Literal::Str(s)) => {
            format!(
                "u_string_eq(&{}, &(const u_string_t){{ (char*)\"{}\", {}u }})",
                mtmp,
                escape_c_string(s),
                s.len()
            )
        }
        (Type::Ref { inner, .. }, Literal::Str(s)) if **inner == Type::OwnedStr => {
            format!(
                "u_string_eq({}, &(const u_string_t){{ (char*)\"{}\", {}u }})",
                mtmp,
                escape_c_string(s),
                s.len()
            )
        }
        _ => "false".to_string(),
    }
}

fn escape_c_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out
}

fn can_lower_async_state_machine(f: &FunctionDecl) -> bool {
    let mut seen_vars: HashSet<String> = HashSet::new();
    for p in &f.params {
        if !seen_vars.insert(p.name.clone()) {
            return false;
        }
    }
    if !collect_unique_var_names_stmts(&f.body, &mut seen_vars) {
        return false;
    }

    let mut has_await = false;
    for (idx, stmt) in f.body.iter().enumerate() {
        if stmt_contains_try(stmt) {
            return false;
        }
        match &stmt.kind {
            StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                if !expr_awaits_are_eager(value) {
                    return false;
                }
                if expr_contains_await(value) {
                    has_await = true;
                }
            }
            StmtKind::Assign { target, value } => {
                if expr_contains_await(target) || !expr_awaits_are_eager(value) {
                    return false;
                }
                if expr_contains_await(value) {
                    has_await = true;
                }
            }
            StmtKind::Expr(e) => {
                if !expr_awaits_are_eager(e) {
                    return false;
                }
                if expr_contains_await(e) {
                    has_await = true;
                }
            }
            StmtKind::Return(opt) => {
                if idx + 1 != f.body.len() {
                    return false;
                }
                if let Some(e) = opt {
                    if !expr_awaits_are_eager(e) {
                        return false;
                    }
                    if expr_contains_await(e) {
                        has_await = true;
                    }
                }
            }
            StmtKind::If { .. }
            | StmtKind::Match { .. }
            | StmtKind::While { .. }
            | StmtKind::ForRange { .. }
            | StmtKind::ForEach { .. }
            | StmtKind::Unsafe(_) => {
                if stmt_contains_await_or_return(stmt) {
                    return false;
                }
            }
            StmtKind::Break | StmtKind::Continue => return false,
        }
    }
    has_await
}

fn collect_tuple_pattern_locals(
    pats: &[TuplePattern],
    elem_tys: &[Type],
    out: &mut Vec<(String, Type)>,
) {
    for (pat, elem_ty) in pats.iter().zip(elem_tys.iter()) {
        match pat {
            TuplePattern::Ident { name, .. } => {
                out.push((name.clone(), elem_ty.clone()));
            }
            TuplePattern::Wildcard => {}
            TuplePattern::Tuple(inner) => {
                if let Type::Tuple(inner_tys) = elem_ty {
                    collect_tuple_pattern_locals(inner, inner_tys, out);
                }
            }
        }
    }
}

fn collect_tuple_pattern_idents(pats: &[TuplePattern], seen: &mut HashSet<String>) -> bool {
    for pat in pats {
        match pat {
            TuplePattern::Ident { name, .. } => {
                if name != "_" && !seen.insert(name.clone()) {
                    return false;
                }
            }
            TuplePattern::Wildcard => {}
            TuplePattern::Tuple(inner) => {
                if !collect_tuple_pattern_idents(inner, seen) {
                    return false;
                }
            }
        }
    }
    true
}

fn collect_match_pattern_idents(pat: &MatchPattern, seen: &mut HashSet<String>) -> bool {
    match pat {
        MatchPattern::Variant {
            binding: Some(b), ..
        } => {
            if b != "_" && !seen.insert(b.clone()) {
                return false;
            }
            true
        }
        MatchPattern::Ident(name) => {
            if name != "_" && !seen.insert(name.clone()) {
                return false;
            }
            true
        }
        MatchPattern::Tuple(pats) => pats.iter().all(|p| collect_match_pattern_idents(p, seen)),
        MatchPattern::Wildcard | MatchPattern::Literal(_) | MatchPattern::Variant { binding: None, .. } => true,
    }
}

fn collect_unique_var_names_stmts(stmts: &[Statement], seen: &mut HashSet<String>) -> bool {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                if name != "_" && !seen.insert(name.clone()) {
                    return false;
                }
                if !collect_unique_var_names_expr(value, seen) {
                    return false;
                }
            }
            StmtKind::LetTuple { bindings, value, .. } => {
                if !collect_tuple_pattern_idents(bindings, seen) {
                    return false;
                }
                if !collect_unique_var_names_expr(value, seen) {
                    return false;
                }
            }
            StmtKind::Assign { target, value } => {
                if !collect_unique_var_names_expr(target, seen)
                    || !collect_unique_var_names_expr(value, seen)
                {
                    return false;
                }
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if !collect_unique_var_names_expr(condition, seen)
                    || !collect_unique_var_names_stmts(then_branch, seen)
                {
                    return false;
                }
                if let Some(eb) = else_branch {
                    if !collect_unique_var_names_stmts(eb, seen) {
                        return false;
                    }
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                if !collect_unique_var_names_expr(scrutinee, seen) {
                    return false;
                }
                for arm in arms {
                    if !collect_match_pattern_idents(&arm.pattern, seen) {
                        return false;
                    }
                    if let Some(g) = &arm.guard {
                        if !collect_unique_var_names_expr(g, seen) {
                            return false;
                        }
                    }
                    if !collect_unique_var_names_stmts(&arm.body, seen) {
                        return false;
                    }
                }
            }
            StmtKind::While { condition, body } => {
                if !collect_unique_var_names_expr(condition, seen)
                    || !collect_unique_var_names_stmts(body, seen)
                {
                    return false;
                }
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                if !seen.insert(variable.clone())
                    || !collect_unique_var_names_expr(start, seen)
                    || !collect_unique_var_names_expr(end, seen)
                    || !collect_unique_var_names_stmts(body, seen)
                {
                    return false;
                }
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                if !seen.insert(variable.clone())
                    || !collect_unique_var_names_expr(iterable, seen)
                    || !collect_unique_var_names_stmts(body, seen)
                {
                    return false;
                }
            }
            StmtKind::Return(opt) => {
                if let Some(e) = opt {
                    if !collect_unique_var_names_expr(e, seen) {
                        return false;
                    }
                }
            }
            StmtKind::Unsafe(body) => {
                if !collect_unique_var_names_stmts(body, seen) {
                    return false;
                }
            }
            StmtKind::Expr(e) => {
                if !collect_unique_var_names_expr(e, seen) {
                    return false;
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
        }
    }
    true
}

fn collect_unique_var_names_expr(expr: &Expression, seen: &mut HashSet<String>) -> bool {
    match &expr.kind {
        ExprKind::Binary { left, right, .. } => {
            collect_unique_var_names_expr(left, seen) && collect_unique_var_names_expr(right, seen)
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Await(operand)
        | ExprKind::Try(operand)
        | ExprKind::Cast { expr: operand, .. } => collect_unique_var_names_expr(operand, seen),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => collect_unique_var_names_expr(receiver, seen),
        ExprKind::Tuple(elems) => elems
            .iter()
            .all(|e| collect_unique_var_names_expr(e, seen)),
        ExprKind::Index { target, index } => {
            collect_unique_var_names_expr(target, seen)
                && collect_unique_var_names_expr(index, seen)
        }
        ExprKind::Call { args, .. } => args.iter().all(|a| collect_unique_var_names_expr(a, seen)),
        ExprKind::CallExpr { callee, args } => {
            collect_unique_var_names_expr(callee, seen)
                && args.iter().all(|a| collect_unique_var_names_expr(a, seen))
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_unique_var_names_expr(receiver, seen)
                && args.iter().all(|a| collect_unique_var_names_expr(a, seen))
        }
        ExprKind::StructInit { fields, .. } => fields
            .iter()
            .all(|(_, v)| collect_unique_var_names_expr(v, seen)),
        ExprKind::EnumInit { payload, .. } => payload
            .as_ref()
            .map_or(true, |p| collect_unique_var_names_expr(p, seen)),
        ExprKind::Match { scrutinee, arms } => {
            if !collect_unique_var_names_expr(scrutinee, seen) {
                return false;
            }
            for arm in arms {
                if !collect_match_pattern_idents(&arm.pattern, seen) {
                    return false;
                }
                if let Some(g) = &arm.guard {
                    if !collect_unique_var_names_expr(g, seen) {
                        return false;
                    }
                }
                if !collect_unique_var_names_expr(&arm.value, seen) {
                    return false;
                }
            }
            true
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_unique_var_names_expr(condition, seen)
                && collect_unique_var_names_expr(then_expr, seen)
                && collect_unique_var_names_expr(else_expr, seen)
        }
        ExprKind::Block { stmts, tail } => {
            collect_unique_var_names_stmts(stmts, seen)
                && collect_unique_var_names_expr(tail, seen)
        }
        ExprKind::FormatString { parts } => parts.iter().all(|p| match p {
            FormatPart::Literal(_) => true,
            FormatPart::Expr(inner) => collect_unique_var_names_expr(inner, seen),
        }),
        ExprKind::Closure { .. }
        | ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. } => true,
    }
}

fn expr_contains_try(expr: &Expression) -> bool {
    match &expr.kind {
        ExprKind::Try(_) => true,
        ExprKind::Binary { left, right, .. } => expr_contains_try(left) || expr_contains_try(right),
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Await(operand)
        | ExprKind::Cast { expr: operand, .. } => expr_contains_try(operand),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => expr_contains_try(receiver),
        ExprKind::Tuple(elems) => elems.iter().any(expr_contains_try),
        ExprKind::Index { target, index } => expr_contains_try(target) || expr_contains_try(index),
        ExprKind::Call { args, .. } => args.iter().any(expr_contains_try),
        ExprKind::CallExpr { callee, args } => {
            expr_contains_try(callee) || args.iter().any(expr_contains_try)
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            expr_contains_try(receiver) || args.iter().any(expr_contains_try)
        }
        ExprKind::StructInit { fields, .. } => fields.iter().any(|(_, v)| expr_contains_try(v)),
        ExprKind::EnumInit { payload, .. } => payload.as_ref().map_or(false, |p| expr_contains_try(p)),
        ExprKind::Match { scrutinee, arms } => {
            expr_contains_try(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map_or(false, expr_contains_try)
                        || expr_contains_try(&a.value)
                })
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            expr_contains_try(condition)
                || expr_contains_try(then_expr)
                || expr_contains_try(else_expr)
        }
        ExprKind::Block { stmts, tail } => {
            stmts.iter().any(stmt_contains_try) || expr_contains_try(tail)
        }
        ExprKind::FormatString { parts } => parts.iter().any(|p| match p {
            FormatPart::Literal(_) => false,
            FormatPart::Expr(inner) => expr_contains_try(inner),
        }),
        ExprKind::Closure { .. }
        | ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. } => false,
    }
}

fn stmt_contains_try(stmt: &Statement) -> bool {
    match &stmt.kind {
        StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => expr_contains_try(value),
        StmtKind::Assign { target, value } => expr_contains_try(target) || expr_contains_try(value),
        StmtKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_contains_try(condition)
                || then_branch.iter().any(stmt_contains_try)
                || else_branch
                    .as_ref()
                    .map_or(false, |b| b.iter().any(stmt_contains_try))
        }
        StmtKind::Match { scrutinee, arms } => {
            expr_contains_try(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map_or(false, expr_contains_try)
                        || a.body.iter().any(stmt_contains_try)
                })
        }
        StmtKind::While { condition, body } => {
            expr_contains_try(condition) || body.iter().any(stmt_contains_try)
        }
        StmtKind::ForRange {
            start, end, body, ..
        } => expr_contains_try(start) || expr_contains_try(end) || body.iter().any(stmt_contains_try),
        StmtKind::ForEach { iterable, body, .. } => {
            expr_contains_try(iterable) || body.iter().any(stmt_contains_try)
        }
        StmtKind::Return(opt) => opt.as_ref().map_or(false, expr_contains_try),
        StmtKind::Unsafe(body) => body.iter().any(stmt_contains_try),
        StmtKind::Expr(e) => expr_contains_try(e),
        StmtKind::Break | StmtKind::Continue => false,
    }
}

fn expr_contains_await(expr: &Expression) -> bool {
    match &expr.kind {
        ExprKind::Await(_) => true,
        ExprKind::Binary { left, right, .. } => {
            expr_contains_await(left) || expr_contains_await(right)
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Try(operand)
        | ExprKind::Cast { expr: operand, .. } => expr_contains_await(operand),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => expr_contains_await(receiver),
        ExprKind::Tuple(elems) => elems.iter().any(expr_contains_await),
        ExprKind::Index { target, index } => {
            expr_contains_await(target) || expr_contains_await(index)
        }
        ExprKind::Call { args, .. } => args.iter().any(expr_contains_await),
        ExprKind::CallExpr { callee, args } => {
            expr_contains_await(callee) || args.iter().any(expr_contains_await)
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            expr_contains_await(receiver) || args.iter().any(expr_contains_await)
        }
        ExprKind::StructInit { fields, .. } => fields.iter().any(|(_, v)| expr_contains_await(v)),
        ExprKind::EnumInit { payload, .. } => {
            payload.as_ref().map_or(false, |p| expr_contains_await(p))
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_contains_await(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map_or(false, expr_contains_await)
                        || expr_contains_await(&a.value)
                })
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            expr_contains_await(condition)
                || expr_contains_await(then_expr)
                || expr_contains_await(else_expr)
        }
        ExprKind::Block { stmts, tail } => {
            stmts.iter().any(stmt_contains_await_or_return) || expr_contains_await(tail)
        }
        ExprKind::Closure { body, .. } => expr_contains_await(body),
        ExprKind::FormatString { parts } => parts.iter().any(|p| match p {
            FormatPart::Literal(_) => false,
            FormatPart::Expr(inner) => expr_contains_await(inner),
        }),
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. } => false,
    }
}

fn stmt_contains_await_or_return(stmt: &Statement) -> bool {
    match &stmt.kind {
        StmtKind::Return(_) => true,
        StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
            expr_contains_await(value)
        }
        StmtKind::Assign { target, value } => {
            expr_contains_await(target) || expr_contains_await(value)
        }
        StmtKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_contains_await(condition)
                || then_branch.iter().any(stmt_contains_await_or_return)
                || else_branch
                    .as_ref()
                    .map_or(false, |b| b.iter().any(stmt_contains_await_or_return))
        }
        StmtKind::Match { scrutinee, arms } => {
            expr_contains_await(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map_or(false, expr_contains_await)
                        || a.body.iter().any(stmt_contains_await_or_return)
                })
        }
        StmtKind::While { condition, body } => {
            expr_contains_await(condition) || body.iter().any(stmt_contains_await_or_return)
        }
        StmtKind::ForRange {
            start, end, body, ..
        } => {
            expr_contains_await(start)
                || expr_contains_await(end)
                || body.iter().any(stmt_contains_await_or_return)
        }
        StmtKind::ForEach { iterable, body, .. } => {
            expr_contains_await(iterable) || body.iter().any(stmt_contains_await_or_return)
        }
        StmtKind::Unsafe(body) => body.iter().any(stmt_contains_await_or_return),
        StmtKind::Expr(e) => expr_contains_await(e),
        StmtKind::Break | StmtKind::Continue => false,
    }
}

fn expr_awaits_are_eager(expr: &Expression) -> bool {
    match &expr.kind {
        ExprKind::Await(inner) => expr_awaits_are_eager(inner),
        ExprKind::Binary {
            op: BinaryOp::And | BinaryOp::Or,
            left,
            right,
        } => !expr_contains_await(left) && !expr_contains_await(right),
        ExprKind::Binary { left, right, .. } => {
            expr_awaits_are_eager(left) && expr_awaits_are_eager(right)
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Cast { expr: operand, .. } => expr_awaits_are_eager(operand),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => expr_awaits_are_eager(receiver),
        ExprKind::Tuple(elems) => elems.iter().all(expr_awaits_are_eager),
        ExprKind::Index { target, index } => {
            expr_awaits_are_eager(target) && expr_awaits_are_eager(index)
        }
        ExprKind::Call { args, .. } => args.iter().all(expr_awaits_are_eager),
        ExprKind::CallExpr { callee, args } => {
            expr_awaits_are_eager(callee) && args.iter().all(expr_awaits_are_eager)
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            expr_awaits_are_eager(receiver) && args.iter().all(expr_awaits_are_eager)
        }
        ExprKind::StructInit { fields, .. } => {
            fields.iter().all(|(_, v)| expr_awaits_are_eager(v))
        }
        ExprKind::EnumInit { payload, .. } => {
            payload.as_ref().map_or(true, |p| expr_awaits_are_eager(p))
        }
        ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::Block { .. }
        | ExprKind::Closure { .. } => !expr_contains_await(expr),
        ExprKind::Try(_) => false,
        ExprKind::FormatString { parts } => parts.iter().all(|p| match p {
            FormatPart::Literal(_) => true,
            FormatPart::Expr(inner) => expr_awaits_are_eager(inner),
        }),
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. } => true,
    }
}

fn collect_stmt_awaits<'a>(stmt: &'a Statement, out: &mut Vec<&'a Expression>) {
    match &stmt.kind {
        StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
            collect_expr_awaits(value, out)
        }
        StmtKind::Assign { value, .. } => collect_expr_awaits(value, out),
        StmtKind::Expr(e) => collect_expr_awaits(e, out),
        StmtKind::Return(Some(e)) => collect_expr_awaits(e, out),
        _ => {}
    }
}

fn collect_expr_awaits<'a>(expr: &'a Expression, out: &mut Vec<&'a Expression>) {
    match &expr.kind {
        ExprKind::Await(inner) => {
            collect_expr_awaits(inner, out);
            out.push(expr);
        }
        ExprKind::Binary { left, right, .. } => {
            collect_expr_awaits(left, out);
            collect_expr_awaits(right, out);
        }
        ExprKind::Unary { operand, .. }
        | ExprKind::Borrow { operand, .. }
        | ExprKind::Cast { expr: operand, .. } => collect_expr_awaits(operand, out),
        ExprKind::FieldAccess { receiver, .. }
        | ExprKind::TupleIndex { receiver, .. } => collect_expr_awaits(receiver, out),
        ExprKind::Tuple(elems) => {
            for e in elems {
                collect_expr_awaits(e, out);
            }
        }
        ExprKind::Index { target, index } => {
            collect_expr_awaits(target, out);
            collect_expr_awaits(index, out);
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_awaits(a, out);
            }
        }
        ExprKind::CallExpr { callee, args } => {
            collect_expr_awaits(callee, out);
            for a in args {
                collect_expr_awaits(a, out);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_expr_awaits(receiver, out);
            for a in args {
                collect_expr_awaits(a, out);
            }
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_expr_awaits(v, out);
            }
        }
        ExprKind::EnumInit { payload, .. } => {
            if let Some(p) = payload {
                collect_expr_awaits(p, out);
            }
        }
        ExprKind::FormatString { parts } => {
            for p in parts {
                if let FormatPart::Expr(inner) = p {
                    collect_expr_awaits(inner, out);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::ownership_checker::OwnershipChecker;
    use crate::parser::Parser;
    use crate::type_checker::TypeChecker;

    #[test]
    fn test_codegen_owned_string_emits_drop() {
        let src = r#"
            fn main() {
                let s = string_from("hello");
                print(s);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);
        assert!(c_code.contains("u_string_from(\"hello\")"));
        assert!(c_code.contains("u_string_drop(&s)"));
    }

    #[test]
    fn test_codegen_stackless_async_state_machine() {
        let src = r#"
            async fn leaf(x: i32) -> i32 {
                return x * 2;
            }

            async fn pipeline(n: i32) -> i32 {
                let a = await leaf(n);
                let b = await leaf(a + 1);
                return a + b;
            }

            fn main() {
                let f = pipeline(5);
                print(await f);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);
        assert!(c_code.contains("/* stackless async state machine: 3 states */"));
        assert!(c_code.contains("u_sm_poll_pipeline"));
        assert!(c_code.contains("u_async_try_suspend"));
        assert!(c_code.contains("switch (__sm->__state)"));
        assert!(c_code.contains("u_async_complete_hdr"));
    }

    #[test]
    fn test_codegen_gui_state_builtins_and_drops() {
        let src = r##"
            fn on_calc() {
                let raw = ui_get_textfield(0);
                let prev = ui_get_state(10);
                ui_set_textfield(1, "42");
                ui_set_state(11, &raw);
                ui_set_state(12, prev);
                ui_set_state(13, float_to_string(3.5));
            }

            ui app {
                Container {
                    width: 200,
                    height: 120,
                    child: Button { label: "Go", onClick: on_calc }
                }
            }
        "##;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        let inc_pos = c_code.find("#include \"u_gui.h\"").expect("missing u_gui.h include");
        let fn_pos = c_code.find("void u_fn_on_calc(void)").expect("missing callback fn");
        assert!(inc_pos < fn_pos, "u_gui.h must be included before callback definitions");
        assert!(c_code.contains("u_string_from(u_gui_active_get_textfield((int32_t)(0)))"));
        assert!(c_code.contains("u_string_from(u_gui_active_get_state((int32_t)(10)))"));
        assert!(c_code.contains("u_gui_active_set_textfield((int32_t)(1), \"42\")"));
        assert!(c_code.contains("u_gui_active_set_state("));
        // Owned `prev` and temporary `float_to_string(3.5)` must be dropped cleanly inside u_fn_on_calc.
        let fn_body = &c_code[fn_pos..];
        let fn_end = fn_body.find("\n}\n").unwrap();
        let fn_body = &fn_body[..fn_end];
        assert!(fn_body.contains("u_string_drop(&raw);"), "raw should be dropped at scope exit");
        assert!(!fn_body.contains("u_string_drop(&prev);"), "moved prev should not be double-dropped");
        assert_eq!(
            fn_body.matches("u_string_drop(&__u_uistr_").count(),
            2,
            "expected exactly 2 temp drops (prev + float_to_string), got:\n{}",
            fn_body
        );
    }

    #[test]
    fn test_codegen_gui_state_noop_stubs_without_ui_block() {
        let src = r#"
            fn main() {
                let s = ui_get_state(0);
                ui_set_state(1, &s);
                let tf = ui_get_textfield(2);
                ui_set_textfield(3, tf);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(!c_code.contains("#include \"u_gui.h\""));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED const char* u_gui_active_get_state(int32_t slot)"));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED void u_gui_active_set_state(int32_t slot, const char* text)"));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED const char* u_gui_active_get_textfield(int32_t id)"));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED void u_gui_active_set_textfield(int32_t id, const char* text)"));
    }

    #[test]
    fn test_codegen_gui_state_readonly_on_change_and_ui_init() {
        let src = r##"
            fn recalc() {
                let raw = ui_get_textfield(0);
                ui_set_textfield(1, &raw);
            }

            fn ui_init() {
                ui_set_textfield_readonly(1, true);
                ui_on_change(recalc);
            }

            ui app {
                Container {
                    width: 200,
                    height: 120,
                    child: Button { label: "Go", onClick: recalc }
                }
            }
        "##;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("u_gui_active_set_textfield_readonly((int32_t)(1), (int32_t)((true) ? 1 : 0))"));
        assert!(
            c_code.contains("u_gui_active_set_on_change(u_fn_recalc)"),
            "expected direct void (*)(void) callback u_fn_recalc, got:\n{}",
            c_code
        );
        assert!(
            !c_code.contains("u_gui_active_set_on_change(((u_fn_"),
            "must not pass fat pointer struct to u_gui_active_set_on_change"
        );
        assert!(c_code.contains("static int __u_gui_init_done_app = 0;"));
        assert!(c_code.contains("u_fn_ui_init();"));
    }

    #[test]
    fn test_codegen_gui_state_readonly_on_change_noop_stubs() {
        let src = r#"
            fn recalc() {}
            fn main() {
                ui_set_textfield_readonly(0, false);
                ui_on_change(recalc);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(!c_code.contains("#include \"u_gui.h\""));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED void u_gui_active_set_textfield_readonly(int32_t id, int32_t readonly)"));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED void u_gui_active_set_on_change(void (*cb)(void))"));
        assert!(c_code.contains("u_gui_active_set_textfield_readonly((int32_t)(0), (int32_t)((false) ? 1 : 0))"));
        assert!(c_code.contains("u_gui_active_set_on_change(u_fn_recalc)"));
    }

    #[test]
    fn test_codegen_no_parentheses_equality_warning() {
        let src = r#"
            fn main() {
                let mut checksum: i32 = 0;
                let flag: i32 = 1;
                if checksum == 0 {
                    print(checksum);
                }
                while checksum == 0 {
                    checksum = 1;
                }
                if (checksum + 1) == 0 {
                    print(1);
                }
                if checksum == 0 && flag == 1 {
                    print(2);
                }
                let picked = if checksum == 0 { 10 } else { 20 };
                print(picked);
                match checksum {
                    0 => { print(0); }
                    _ => { print(1); }
                }
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(
            c_code.contains("if (checksum == 0) {"),
            "expected single-paren equality in if, got:\n{}",
            c_code
        );
        assert!(!c_code.contains("if ((checksum == 0))"));
        assert!(
            c_code.contains("while (checksum == 0) {"),
            "expected single-paren equality in while, got:\n{}",
            c_code
        );
        assert!(!c_code.contains("while ((checksum == 0))"));
        assert!(c_code.contains("if (u_wrap_add_i32(checksum, 1) == 0) {"));
        assert!(!c_code.contains("if ((u_wrap_add_i32(checksum, 1) == 0))"));
        assert!(c_code.contains("if ((checksum == 0) && (flag == 1)) {"));
        assert!(!c_code.contains("if ((__u_match_"));
        assert_eq!(strip_outer_parens("(checksum == 0)"), "checksum == 0");
        assert_eq!(strip_outer_parens("((a) == (b))"), "(a) == (b)");
        assert_eq!(strip_outer_parens("(a) == (b)"), "(a) == (b)");
        assert_eq!(
            strip_outer_parens(r#"(f("(")) == (g(")"))"#),
            r#"(f("(")) == (g(")"))"#
        );
    }

    #[test]
    fn test_codegen_wrapping_signed_arith_and_masked_shifts() {
        let src = r#"
            fn calc(a: i32, b: i32, c: i64, d: i64) -> i32 {
                let s = (a + b) - (a * b);
                let n = -s;
                let sh = (n << 35) >> 2;
                let _big = (c + d) * (-c);
                return sh;
            }
            fn main() {
                print(calc(1, 2, 3, 4));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("u_wrap_add_i32(a, b)"));
        assert!(c_code.contains("u_wrap_sub_i32("));
        assert!(c_code.contains("u_wrap_mul_i32(a, b)"));
        assert!(c_code.contains("u_wrap_neg_i32(s)"));
        assert!(c_code.contains("u_shl_i32(n, (uint32_t)(35))"));
        assert!(c_code.contains("u_shr_i32("));
        assert!(c_code.contains("u_wrap_add_i64(c, d)"));
        assert!(c_code.contains("u_wrap_mul_i64("));
        assert!(c_code.contains("u_wrap_neg_i64(c)"));
    }

    #[test]
    fn test_codegen_left_to_right_hoisting_and_short_circuit() {
        let src = r#"
            fn f(x: i32) -> i32 { return x + 1; }
            fn g(x: i32) -> i32 { return x + 2; }
            fn pair(a: i32, b: i32) -> i32 { return a + b; }
            fn pure_add(a: i32, b: i32) -> i32 { return a + b; }
            fn main() {
                let x: i32 = 1;
                let y: i32 = 2;
                let _p = pure_add(x, y);
                let _q = pair(f(x), g(y));
                let _b = f(x) + g(y);
                let _sc = (x > 0) && (f(x) + g(y) > 0);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("u_fn_pure_add(x, y)"));
        assert!(c_code.contains("__u_arg_"));
        assert!(c_code.contains("__u_lhs_"));
        assert!(c_code.contains("__u_rhs_"));
        assert!(c_code.contains("__u_sc_"));
    }

    #[test]
    fn test_codegen_inline_actor_cycle_guard_and_hard_cap() {
        let src = r#"
            actor Counter {
                var n: i32 = 0;
                fn inc(self) { self.n = self.n + 1; }
                fn get(self) -> i32 { return self.n; }
            }
            fn main() {
                let c = spawn Counter;
                c.inc();
                print(c.get());
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("U_ACTOR_MBOX_HARD_CAPACITY"));
        assert!(c_code.contains("u__tls_actor_stack"));
        assert!(c_code.contains("u_actor_is_on_current_thread(mbox)"));
    }

    #[test]
    fn test_codegen_line_directives_opt_in_and_escaped() {
        let src = "fn main() {\n    let a: i32 = 1;\n    let b: i32 = 2; let c: i32 = 3;\n    print(a + b + c);\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();

        // Default (no source file) emits zero `#line` directives.
        let default_c = CGenerator::new(&tinfo, &plan).generate(&prog);
        assert!(
            !default_c.contains("#line "),
            "default CGenerator must not emit #line directives"
        );

        // Opt-in `with_source_file` emits escaped `#line` directives and deduplicates same-line stmts.
        let mapped_c = CGenerator::new(&tinfo, &plan)
            .with_source_file(r#"C:\proj\my "app".ul"#)
            .generate(&prog);
        let expected_path = r#"C:\\proj\\my \"app\".ul"#;
        assert!(mapped_c.contains(&format!("#line 2 \"{}\"", expected_path)));
        assert_eq!(
            mapped_c
                .matches(&format!("#line 3 \"{}\"", expected_path))
                .count(),
            1,
            "two statements on line 3 must emit only one #line 3 directive:\n{}",
            mapped_c
        );
        assert!(mapped_c.contains(&format!("#line 4 \"{}\"", expected_path)));
    }

    #[test]
    fn test_codegen_enhanced_u_check_leaks_runtime() {
        let src = r#"
            fn main() {
                let s = string_from("ok");
                print(s);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("typedef struct {\n    size_t size;\n    size_t magic;\n} u_alloc_hdr_t;"));
        assert!(c_code.contains("U_ALLOC_HDR_SIZE"));
        assert!(c_code.contains("U_ALLOC_HDR_MAGIC"));
        assert!(c_code.contains("u__live_allocs"));
        assert!(c_code.contains("u__total_allocs"));
        assert!(c_code.contains("u__total_frees"));
        assert!(c_code.contains("u__peak_live_allocs"));
        assert!(c_code.contains("u__live_bytes"));
        assert!(c_code.contains("u__peak_live_bytes"));
        assert!(c_code.contains("u__check_leaks_atexit"));
        assert!(c_code.contains("[U_CHECK_LEAKS] U_LEAK_DETECTED:"));
        assert!(c_code.contains("total allocs=%lld, frees=%lld, peak_allocs=%lld, peak_bytes=%lld"));
        assert!(c_code.contains("_Exit(99);"));
    }

    #[test]
    fn test_codegen_export_and_no_mangle_abi_emission() {
        let src = r#"
            #[export]
            fn add(a: i32, b: i32) -> i32 { return a + b; }

            #[export("custom_mul")]
            fn mul(a: i32, b: i32) -> i32 { return a * b; }

            #[no_mangle]
            fn helper(x: i32) -> i32 { return add(x, mul(x, 2)); }

            fn internal(x: i32) -> i32 { return helper(x); }

            fn main() {
                let f: fn(i32, i32) -> i32 = mul;
                print(f(1, 2) + internal(3));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("#define U_EXPORT __declspec(dllexport)"));
        assert!(c_code.contains("#define U_EXPORT __attribute__((visibility(\"default\")))"));

        assert!(c_code.contains("U_EXPORT int32_t add(int32_t a, int32_t b);"));
        assert!(c_code.contains("U_EXPORT int32_t add(int32_t a, int32_t b) {"));
        assert!(!c_code.contains("static inline U_MAYBE_UNUSED int32_t add("));
        assert!(!c_code.contains("u_fn_add("));

        assert!(c_code.contains("U_EXPORT int32_t custom_mul(int32_t a, int32_t b);"));
        assert!(c_code.contains("U_EXPORT int32_t custom_mul(int32_t a, int32_t b) {"));
        assert!(!c_code.contains("u_fn_mul("));

        assert!(c_code.contains("\nint32_t helper(int32_t x);"));
        assert!(c_code.contains("\nint32_t helper(int32_t x) {"));
        assert!(!c_code.contains("U_EXPORT int32_t helper("));
        assert!(!c_code.contains("static inline U_MAYBE_UNUSED int32_t helper("));
        assert!(!c_code.contains("u_fn_helper("));

        // Internal calls and closure trampolines resolve to exported/no_mangle symbol names
        // (left-to-right hoisting may place `custom_mul(x, 2)` in a temporary before `add(...)`).
        assert!(c_code.contains("custom_mul(x, 2)"));
        assert!(c_code.contains("add(x, ") || c_code.contains("add("));
        assert!(c_code.contains("return helper(x);"));
        assert!(c_code.contains("return custom_mul(__a0, __a1);"));

        // Non-attributed functions remain static inline with u_fn_ prefix.
        assert!(c_code.contains("static inline U_MAYBE_UNUSED int32_t u_fn_internal(int32_t x);"));
        assert!(c_code.contains("u_fn_internal(3)"));
    }

    #[test]
    fn test_codegen_repr_c_markers_and_no_export_macro_when_unused() {
        let src = r#"
            #[repr(C)]
            struct Point {
                x: i32,
                y: i32,
            }

            #[repr(C)]
            enum Msg {
                Ping,
                Value(i32),
            }

            #[repr(C)]
            enum Status {
                Ok,
                Err,
            }

            #[no_mangle]
            fn make_point(x: i32, y: i32) -> Point {
                return Point { x: x, y: y };
            }

            fn main() {
                let p = make_point(1, 2);
                let _m = Msg::Value(p.x);
                let _s = Status::Ok;
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(
            !c_code.contains("U_EXPORT"),
            "programs with only #[no_mangle] must not emit U_EXPORT macro or qualifier"
        );
        assert!(c_code.contains("/* #[repr(C)] */\nstruct u_type_Point {"));
        assert!(c_code.contains(
            "/* #[repr(C)] */\n/* C99 layout: int32_t tag followed by payload union */\nstruct u_type_Msg {"
        ));
        assert!(c_code.contains(
            "/* #[repr(C)] */\n/* C99 layout: int32_t tag */\nstruct u_type_Status {"
        ));
    }

    #[test]
    fn test_codegen_no_abi_attrs_keeps_default_output() {
        let src = r#"
            struct Plain { a: i32 }
            fn plain_add(a: i32, b: i32) -> i32 { return a + b; }
            fn main() {
                let p = Plain { a: plain_add(1, 2) };
                print(p.a);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(!c_code.contains("U_EXPORT"));
        assert!(!c_code.contains("#[repr(C)]"));
        assert!(c_code.contains("static inline U_MAYBE_UNUSED int32_t u_fn_plain_add(int32_t a, int32_t b);"));
        assert!(c_code.contains("u_fn_plain_add(1, 2)"));
    }

    #[test]
    fn test_codegen_u64_and_char_support() {
        let src = r#"
            const MAX_TAG: u64 = 42;
            const SEP: char = ',';

            fn match_char(c: char) -> i32 {
                return match c {
                    'a' => 1,
                    'ñ' => 2,
                    '🚀' => 3,
                    _ => 0,
                };
            }

            fn match_u64(v: u64) -> i32 {
                return match v {
                    0 => 0,
                    42 => 1,
                    _ => 2,
                };
            }

            fn main() {
                let a: u64 = 10;
                let b: u64 = a + MAX_TAG;
                let c: u64 = b - a;
                let d: u64 = a * c;
                print(d);
                let mut m_u64 = hashmap_new<u64, i32>();
                m_u64.insert(b, match_u64(b));

                let ch: char = 'é';
                let emoji: char = '🚀';
                print(ch);
                print(emoji);
                let code_u32: u32 = ch as u32;
                let code_u8: u8 = SEP as u8;
                let back1: char = code_u32 as char;
                let back2: char = code_u8 as char;
                print(f"{b}:{ch}:{back1}:{back2}");
                let mut m_char = hashmap_new<char, i32>();
                m_char.insert(ch, match_char(ch));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        // u64 type mapping, literals, wrapping (must NOT route through signed i64 helpers)
        assert!(c_code.contains("static U_MAYBE_UNUSED const uint64_t MAX_TAG = UINT64_C(42);"));
        assert!(c_code.contains("uint64_t a = UINT64_C(10);"));
        assert!(c_code.contains("u_print_u64(d)"));
        assert!(c_code.contains("u_strbuf_append_u64(&") && c_code.contains(", b);"));
        assert!(c_code.contains("u_hash_u64"));
        assert!(c_code.contains("u_eq_u64"));
        assert!(c_code.contains("u_hm_u64_i32"));
        assert!(!c_code.contains("u_wrap_add_i64(a, MAX_TAG)"));
        assert!(!c_code.contains("u_wrap_sub_i64(b, a)"));
        assert!(!c_code.contains("u_wrap_mul_i64(a, c)"));
        assert!(c_code.contains("UINT64_C(42)"));

        // char type mapping, Unicode scalar literals, UTF-8 helpers, HashMap, match, casts
        assert!(c_code.contains("static U_MAYBE_UNUSED const uint32_t SEP = UINT32_C(44);"));
        assert!(c_code.contains("u_encode_utf8(uint32_t c, char* out)"));
        assert!(c_code.contains("u_print_char("));
        assert!(c_code.contains("u_str_from_char("));
        assert!(c_code.contains("u_hash_char"));
        assert!(c_code.contains("u_eq_char"));
        assert!(c_code.contains("u_hm_char_i32"));
        assert!(c_code.contains("UINT32_C(233)")); // 'é'
        assert!(c_code.contains("UINT32_C(241)")); // 'ñ'
        assert!(c_code.contains("UINT32_C(128640)")); // '🚀'
        assert!(c_code.contains("== UINT32_C(97)")); // 'a'
        assert!(c_code.contains("((uint32_t)(ch))"));
        assert!(c_code.contains("((uint8_t)(SEP))"));
        assert!(c_code.contains("((uint32_t)(code_u32))"));
        assert!(c_code.contains("((uint32_t)(code_u8))"));
    }

    #[test]
    fn test_codegen_match_guards_stmt_and_expr() {
        let src = r#"
            enum Msg {
                Text(String),
                Num(i32),
                Empty,
            }

            fn handle_stmt(m: Msg) -> i32 {
                match m {
                    Msg::Text(s) if string_len(&s) > 2 => {
                        let out = string_len(&s) as i32;
                        print(s);
                        return out;
                    },
                    Msg::Text(s) => {
                        print(s);
                        return 0;
                    },
                    Msg::Num(n) if n > 10 => {
                        return n;
                    },
                    Msg::Num(_) => {
                        return -1;
                    },
                    Msg::Empty => {
                        return -2;
                    },
                }
            }

            fn handle_expr(m: &Msg) -> i32 {
                return match m {
                    Msg::Text(s) if string_len(&f"{s}!") > 3 => 100,
                    Msg::Text(_) => 10,
                    Msg::Num(n) if *n > 0 => *n,
                    _ => 0,
                };
            }

            fn lit_guard(x: i32) -> i32 {
                return match x {
                    0 if false => -1,
                    0 => 42,
                    _ if x < 0 => -x,
                    _ => x,
                };
            }

            fn tuple_guard(t: (i32, i32)) -> i32 {
                var out: i32 = 0;
                match t {
                    (a, b) if a == b => {
                        out = 1;
                    },
                    (a, b) if a > b => {
                        out = a - b;
                    },
                    (_, _) => {
                        out = -1;
                    },
                }
                return out;
            }

            fn main() {
                let m = Msg::Text(string_from("hi"));
                print(handle_expr(&m));
                print(handle_stmt(m));
                print(lit_guard(0));
                print(tuple_guard((3, 1)));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        // Guarded enum match must NOT emit a non-fallthrough `switch (match_...tag)`.
        let stmt_fn = c_code
            .split("u_fn_handle_stmt(")
            .nth(2)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(
            !stmt_fn.contains("switch ("),
            "guarded stmt enum match must use if/matched chain, not switch:\n{}",
            stmt_fn
        );
        assert!(stmt_fn.contains("bool __u_matched_"));
        assert!(stmt_fn.contains("if (!__u_matched_"));
        // Guarded arm with String binding must NOT drop the enum before checking the guard.
        let tag0_pos = stmt_fn.find(".tag == 0)").unwrap();
        let guard_pos = stmt_fn[tag0_pos..].find("u_string_len(").unwrap() + tag0_pos;
        assert!(
            !stmt_fn[tag0_pos..guard_pos].contains("u_drop_Msg"),
            "must not drop Msg before guard succeeds:\n{}",
            stmt_fn
        );

        let expr_fn = c_code
            .split("u_fn_handle_expr(")
            .nth(2)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(
            !expr_fn.contains("switch ("),
            "guarded expr enum match must use if/matched chain, not switch:\n{}",
            expr_fn
        );
        assert!(expr_fn.contains("bool __u_matched_"));
        assert!(expr_fn.contains("u_strbuf_init(&")); // f-string pre_stmt emitted inside guard

        let lit_fn = c_code
            .split("u_fn_lit_guard(")
            .nth(2)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(lit_fn.contains("bool __u_matched_"));
        assert!(lit_fn.contains("if (!__u_matched_"));

        let tup_fn = c_code
            .split("u_fn_tuple_guard(")
            .nth(2)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(tup_fn.contains("bool __u_matched_"));
        assert!(tup_fn.contains("if (!__u_matched_"));
    }

    #[test]
    fn test_codegen_match_unguarded_keeps_switch() {
        let src = r#"
            enum Color { Red, Green, Blue }
            fn code(c: Color) -> i32 {
                return match c {
                    Color::Red => 1,
                    Color::Green => 2,
                    Color::Blue => 3,
                };
            }
            fn main() {
                print(code(Color::Red));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("switch ("));
        assert!(!c_code.contains("bool __u_matched_"));
    }

    #[test]
    fn test_codegen_repeated_wildcard_let_and_async_sm() {
        let src = r#"
            async fn leaf(x: i32) -> i32 {
                return x + 1;
            }

            async fn discard_async(n: i32) -> i32 {
                let _ = n;
                let _ = string_from("before_await");
                let a = await leaf(n);
                let _ = true;
                let _ = string_from("after_await");
                let mut v = vec_new<i32>();
                v.push(a);
                let _ = v;
                let _ = 42;
                return a;
            }

            fn main() {
                let _ = 1;
                let _ = 2;
                let _ = string_from("s1");
                let _ = true;
                let _ = string_from("s2");
                let mut v = vec_new<i32>();
                v.push(10);
                let _ = v;
                let _ = 99;
                let (_, _) = (string_from("ta"), string_from("tb"));
                let (_, _) = (1, 2);
                let f = discard_async(4);
                print(await f);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("__u_discard_"));
        assert!(!c_code.contains("int32_t _ ="));
        assert!(!c_code.contains("u_string _ ="));
        assert!(!c_code.contains("bool _ ="));
        assert!(!c_code.contains("u_vec_i32 _ ="));
        assert!(!c_code.contains("__drop__"));
        assert!(!c_code.contains("u_string_drop(&_)"));
        assert!(c_code.contains("u_string_drop(&__u_discard_"));
        assert!(c_code.contains("u_vec_drop_i32(&__u_discard_"));
        assert!(c_code.contains("/* stackless async state machine: 2 states */"));
        assert!(c_code.contains("u_sm_poll_discard_async"));
    }

    #[test]
    fn test_codegen_repeated_wildcard_let_c99_no_leaks() {
        let src = r#"
            async fn leaf(x: i32) -> i32 {
                return x * 2;
            }

            async fn discard_async(n: i32) -> i32 {
                let _ = n;
                let _ = string_from("sm1");
                let a = await leaf(n);
                let _ = string_from("sm2");
                let _ = false;
                return a;
            }

            fn main() {
                let _ = 1;
                let _ = 2;
                let _ = string_from("a");
                let _ = true;
                let s1 = string_from("b");
                let _ = s1;
                let _ = 42;
                let s2 = string_from("c");
                let _ = s2;
                var v1 = vec_new<i32>();
                v1.push(1);
                v1.push(2);
                let _ = v1;
                var v2 = vec_new<i32>();
                v2.push(3);
                let _ = v2;
                let _ = 99;
                let keep = string_from("keep");
                let _ = &keep;
                if true {
                    let _ = 10;
                    let _ = string_from("if1");
                    let _ = string_from("if2");
                    let _ = false;
                }
                for i in 0..3 {
                    let _ = i;
                    let _ = string_from("for1");
                    let _ = i + 1;
                    let _ = string_from("for2");
                }
                var w: i32 = 0;
                while w < 2 {
                    let _ = w;
                    let _ = string_from("while1");
                    let _ = w * 2;
                    let _ = string_from("while2");
                    w = w + 1;
                }
                let (_, _) = (string_from("t1"), string_from("t2"));
                let (_, _) = (10, 20);
                let f = discard_async(5);
                print(await f);
                print(keep);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        let cc = ["gcc", "clang", "cc"]
            .into_iter()
            .find(|cand| {
                std::process::Command::new(cand)
                    .arg("--version")
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            })
            .expect("no host C compiler found");

        let tmp_dir = std::env::temp_dir().join(format!(
            "u-wildcard-let-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let c_path = tmp_dir.join("prog.c");
        let bin_path = tmp_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        std::fs::write(&c_path, &c_code).unwrap();

        let mut cmd = std::process::Command::new(cc);
        cmd.args([
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-DU_CHECK_LEAKS",
        ])
        .arg(&c_path);
        if !cfg!(windows) {
            cmd.arg("-pthread");
        }
        cmd.arg("-o").arg(&bin_path);
        let cc_out = cmd.output().expect("failed to invoke C compiler");
        if !cc_out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            panic!(
                "C compiler failed under -std=c99 -Wall -Wextra -Werror!\n--- STDERR ---\n{}\n--- C ---\n{}",
                String::from_utf8_lossy(&cc_out.stderr),
                c_code
            );
        }

        let run_out = std::process::Command::new(&bin_path)
            .output()
            .expect("failed to run test binary");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            run_out.status.success(),
            "binary exited with {:?}\nstderr: {}",
            run_out.status.code(),
            stderr
        );
        assert!(
            !stderr.contains("U_LEAK_DETECTED"),
            "heap leak detected:\n{}",
            stderr
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "10\nkeep\n");
    }

    #[test]
    fn test_codegen_sync_primitives_c99_no_leaks() {
        let src = r#"
            async fn worker_mutex(m: i64, a: i64, n: i64) -> i64 {
                var i: i64 = 0;
                while i < n {
                    sync_mutex_lock(m);
                    let cur = sync_atomic_i64_load(a);
                    sync_atomic_i64_store(a, cur + 1);
                    sync_mutex_unlock(m);
                    i = i + 1;
                }
                return n;
            }
            async fn worker_chan_i64(ch: i64, start: i64, n: i64) -> i64 {
                var i: i64 = 0;
                while i < n {
                    let _ok = sync_chan_i64_send(ch, start + i);
                    i = i + 1;
                }
                return n;
            }
            async fn worker_chan_str(ch: i64, prefix: String, n: i64) -> i64 {
                var i: i64 = 0;
                while i < n {
                    let num = int_to_string(i);
                    let msg = string_concat(&prefix, &num);
                    let _ok = sync_chan_str_send(ch, &msg);
                    i = i + 1;
                }
                return n;
            }
            fn main() {
                let m = sync_mutex_new();
                if !sync_mutex_try_lock(m) { print("mfail"); }
                if sync_mutex_try_lock(m) { print("mrec"); }
                sync_mutex_unlock(m);

                let rw = sync_rwlock_new();
                if !sync_rwlock_try_read_lock(rw) { print("rfail1"); }
                if !sync_rwlock_try_read_lock(rw) { print("rfail2"); }
                if sync_rwlock_try_write_lock(rw) { print("wbad"); }
                sync_rwlock_read_unlock(rw);
                sync_rwlock_read_unlock(rw);
                sync_rwlock_write_lock(rw);
                if sync_rwlock_try_read_lock(rw) { print("rbad"); }
                sync_rwlock_write_unlock(rw);
                sync_rwlock_destroy(rw);

                let a = sync_atomic_i64_new(0);
                let fm1 = worker_mutex(m, a, 200);
                let fm2 = worker_mutex(m, a, 200);
                let _rm1 = await fm1;
                let _rm2 = await fm2;
                let _prev = sync_atomic_i64_fetch_add(a, 5);
                let cas_ok = sync_atomic_i64_compare_exchange(a, 405, 410);
                if !cas_ok { print("casfail"); }
                print(sync_atomic_i64_load(a));
                sync_atomic_i64_destroy(a);
                sync_mutex_destroy(m);

                let ci = sync_chan_i64_new(4);
                let fc1 = worker_chan_i64(ci, 1, 25);
                let fc2 = worker_chan_i64(ci, 26, 25);
                var sum: i64 = 0;
                var got: i64 = 0;
                while got < 50 {
                    let v = sync_chan_i64_recv(ci);
                    if io_last_ok() {
                        sum = sum + v;
                        got = got + 1;
                    }
                }
                let _rc1 = await fc1;
                let _rc2 = await fc2;
                sync_chan_i64_close(ci);
                if !sync_chan_i64_is_closed(ci) { print("copen"); }
                print(sync_chan_i64_len(ci));
                print(sum);
                sync_chan_i64_destroy(ci);

                let cs = sync_chan_str_new(2);
                let fs1 = worker_chan_str(cs, string_from("A:"), 10);
                var sg: i64 = 0;
                while sg < 10 {
                    let _s = sync_chan_str_recv(cs);
                    if io_last_ok() { sg = sg + 1; }
                }
                let _rs1 = await fs1;
                let leftover = string_from("drop-me");
                let _ok2 = sync_chan_str_try_send(cs, &leftover);
                if sync_chan_str_len(cs) != 1 { print("slen"); }
                sync_chan_str_close(cs);
                let _ = sync_chan_str_is_closed(cs);
                let _ = sync_chan_str_try_recv(cs);
                let _ = sync_chan_str_try_send(cs, &leftover);
                sync_chan_str_destroy(cs);
                print(sg);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        assert!(program_uses_sync(&prog), "program_uses_sync must be true");
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        let cc = ["gcc", "clang", "cc"]
            .into_iter()
            .find(|cand| {
                std::process::Command::new(cand)
                    .arg("--version")
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            })
            .expect("no host C compiler found");

        let tmp_dir = std::env::temp_dir().join(format!(
            "u-sync-primitives-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let c_path = tmp_dir.join("prog.c");
        let bin_path = tmp_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        std::fs::write(&c_path, &c_code).unwrap();

        let mut cmd = std::process::Command::new(cc);
        cmd.args([
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-DU_CHECK_LEAKS",
        ])
        .arg(&c_path);
        if !cfg!(windows) {
            cmd.arg("-pthread");
        }
        cmd.arg("-o").arg(&bin_path);
        let cc_out = cmd.output().expect("failed to invoke C compiler");
        if !cc_out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            panic!(
                "C compiler failed under -std=c99 -Wall -Wextra -Werror!\n--- STDERR ---\n{}\n--- C ---\n{}",
                String::from_utf8_lossy(&cc_out.stderr),
                c_code
            );
        }

        let run_out = std::process::Command::new(&bin_path)
            .output()
            .expect("failed to run test binary");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            run_out.status.success(),
            "binary exited with {:?}\nstderr: {}",
            run_out.status.code(),
            stderr
        );
        assert!(
            !stderr.contains("U_LEAK_DETECTED"),
            "heap leak detected:\n{}",
            stderr
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "410\n0\n1275\n10\n");
    }

    #[test]
    fn test_codegen_perf_optimizations_emitted() {
        let src = r#"
            fn main() {
                var v = vec_new<i32>();
                v.push(1);
                let _c = v.clone();
                var m = hashmap_new<String, i32>();
                m.insert(string_from("a"), 1);
                let _mc = m.clone();
                let _ks = m.keys();
                let s = f"v={v[0]}, b={true}, ch={'x'}, p={3.5}";
                print(s);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        assert!(c_code.contains("& (m->cap - 1"));
        assert!(c_code.contains("& (new_cap - 1"));
        assert!(c_code.contains("size_t tombs;"));
        assert!(c_code.contains("m->tombs++;"));
        assert!(c_code.contains("m->tombs--;"));
        assert!(c_code.contains("m->tombs = 0;"));
        assert!(c_code.contains("(m->len + m->tombs + 1) * 10 >= m->cap * 7"));
        assert!(c_code.contains("u_realloc("));
        assert!(c_code.contains("u__vec_oob_panic"));
        assert!(c_code.contains("u_strbuf_t"));
        assert!(c_code.contains("u_strbuf_init(&"));
        assert!(c_code.contains("u_strbuf_finish(&"));
        assert!(c_code.contains("u_string_from_len("));
        assert!(!c_code.contains("u_vec_push_i32(&dst,"));
        assert!(!c_code.contains("% m->cap"));
        assert!(!c_code.contains("% new_cap"));

        let parse_i64_fn = c_code
            .split("u_str_parse_i64(")
            .nth(1)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(!parse_i64_fn.contains("u_str_trim("));
        let parse_f64_fn = c_code
            .split("u_str_parse_f64(")
            .nth(1)
            .unwrap()
            .split("\nstatic inline")
            .next()
            .unwrap();
        assert!(!parse_f64_fn.contains("u_str_trim("));
    }

    #[test]
    fn test_codegen_perf_optimizations_c99_runtime_no_leaks() {
        let cc = ["gcc", "clang", "cc"].into_iter().find(|bin| {
            std::process::Command::new(bin)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        });
        let Some(cc) = cc else {
            return;
        };

        let src = r#"
            fn main() {
                var v = vec_new<i32>();
                var i: i32 = 0;
                while i < 40 {
                    v.push(i);
                    i = i + 1;
                }
                let vc = v.clone();
                print(vc[39]);

                var vs = vec_new<String>();
                vs.push(string_from("alpha"));
                vs.push(string_from("beta"));
                let vsc = vs.clone();
                print(string_len(&vsc[1]));

                var m = hashmap_new<String, i32>();
                var j: i32 = 0;
                while j < 50 {
                    let k = f"k_{j}";
                    m.insert(k, j);
                    let rk = f"k_{j}";
                    let _ = m.remove(&rk);
                    j = j + 1;
                }
                m.insert(string_from("keep1"), 11);
                m.insert(string_from("keep2"), 22);
                let mc = m.clone();
                let k1 = string_from("keep1");
                let k2 = string_from("keep2");
                print(mc.get_or(&k1, -1) + mc.get_or(&k2, -1));
                let ks = mc.keys();
                print(ks.len());
                let es = mc.entries();
                print(es.len());

                let empty = f"";
                print(string_len(&empty));
                let short = f"{v[10]}-{true}-{'Z'}-{2.5}";
                print(short);
                let long_s = f"012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789{short}-tail-{42}";
                print(string_len(&long_s));
                let inner = f"inner:{vc[5]}";
                let nested = f"<{inner}>";
                print(nested);

                let pi_in = string_from("  -42\t\n");
                print(str_parse_i64(&pi_in));
                let pf_in = string_from("  3.5  ");
                print(str_parse_f64(&pf_in));
                let bad_in = string_from("12abc");
                print(str_parse_i64(&bad_in));
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        let tmp_dir = std::env::temp_dir().join(format!(
            "u_codegen_perf_opts_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let c_path = tmp_dir.join("prog.c");
        let bin_path = tmp_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        std::fs::write(&c_path, &c_code).unwrap();

        let cc_out = std::process::Command::new(cc)
            .args([
                "-std=c99",
                "-O3",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-DU_CHECK_LEAKS",
            ])
            .arg(&c_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .expect("failed to invoke C compiler");
        if !cc_out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            panic!(
                "C compiler failed under -std=c99 -O3 -Wall -Wextra -Werror!\n--- STDERR ---\n{}\n--- C ---\n{}",
                String::from_utf8_lossy(&cc_out.stderr),
                c_code
            );
        }

        let run_out = std::process::Command::new(&bin_path)
            .output()
            .expect("failed to run test binary");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            run_out.status.success(),
            "binary exited with {:?}\nstderr: {}",
            run_out.status.code(),
            stderr
        );
        assert!(
            !stderr.contains("U_LEAK_DETECTED"),
            "heap leak detected:\n{}",
            stderr
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "39\n4\n33\n2\n2\n0\n10-true-Z-2.5\n141\n<inner:5>\n-42\n3.5\n0\n");
    }

    #[test]
    fn test_partial_move_tuple_and_scoped_var_names_c99_no_leaks() {
        let src = r#"
            struct Token {
                lexeme: String,
                line: i32,
            }

            struct NextTok {
                ok: bool,
                tok: Token,
            }

            struct OtherRes {
                label: String,
                count: i32,
            }

            fn make_tok_pair() -> (bool, Token) {
                return (true, Token { lexeme: string_from("ident"), line: 1 });
            }

            fn make_next_tok() -> NextTok {
                return NextTok { ok: true, tok: Token { lexeme: string_from("kw"), line: 2 } };
            }

            fn make_other_res() -> OtherRes {
                return OtherRes { label: string_from("ok"), count: 7 };
            }

            fn move_from_tuple() -> String {
                let res = make_tok_pair();
                let tok = res.1;
                if true {
                    let res = make_other_res();
                    print(res.count);
                }
                return tok.lexeme;
            }

            fn move_from_struct() -> String {
                let res = make_next_tok();
                let t = res.tok;
                return t.lexeme;
            }

            fn unrelated_res_user() -> i32 {
                let res = make_other_res();
                return res.count;
            }

            fn main() {
                let a = move_from_tuple();
                let b = move_from_struct();
                let c = unrelated_res_user();
                print(a);
                print(b);
                print(c);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        let c_code = CGenerator::new(&tinfo, &plan).generate(&prog);

        // Tuple partial-move drop must use C tuple member `.f1`, never `.1` or `._1`.
        assert!(
            c_code.contains("&res.f1"),
            "expected tuple partial-move drop on &res.f1:\n{}",
            c_code
        );
        assert!(!c_code.contains("&res.1"));
        assert!(!c_code.contains("&res._1"));

        // `unrelated_res_user` must not inherit `__drop_res_1` or `__drop_res_tok` from other fns.
        let unrelated_fn = c_code
            .split("u_fn_unrelated_res_user(")
            .nth(1)
            .expect("missing u_fn_unrelated_res_user")
            .split("\n}\n")
            .next()
            .unwrap();
        assert!(
            !unrelated_fn.contains("__drop_res_1"),
            "leaked __drop_res_1 into unrelated_res_user:\n{}",
            unrelated_fn
        );
        assert!(
            !unrelated_fn.contains("__drop_res_tok"),
            "leaked __drop_res_tok into unrelated_res_user:\n{}",
            unrelated_fn
        );

        let cc = ["gcc", "clang", "cc"].into_iter().find(|bin| {
            std::process::Command::new(bin)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        });
        let Some(cc) = cc else {
            return;
        };

        let tmp_dir = std::env::temp_dir().join(format!(
            "u_partial_move_scoped_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let c_path = tmp_dir.join("prog.c");
        let bin_path = tmp_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        std::fs::write(&c_path, &c_code).unwrap();

        let cc_out = std::process::Command::new(cc)
            .args([
                "-std=c99",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-DU_CHECK_LEAKS",
            ])
            .arg(&c_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .expect("failed to invoke C compiler");
        if !cc_out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            panic!(
                "C compiler failed under -std=c99 -O2 -Wall -Wextra -Werror!\n--- STDERR ---\n{}\n--- C ---\n{}",
                String::from_utf8_lossy(&cc_out.stderr),
                c_code
            );
        }

        let run_out = std::process::Command::new(&bin_path)
            .output()
            .expect("failed to run test binary");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            run_out.status.success(),
            "binary exited with {:?}\nstderr: {}",
            run_out.status.code(),
            stderr
        );
        assert!(
            !stderr.contains("U_LEAK_DETECTED"),
            "heap leak detected:\n{}",
            stderr
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "7\nident\nkw\n7\n");
    }
}
