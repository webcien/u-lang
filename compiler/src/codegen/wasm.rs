//! Freestanding ISO C99 Code Generator targeting `wasm32-freestanding` and
//! bare-metal microcontrollers (such as `RV32I` / `riscv32-unknown-elf`).
//!
//! Emits 100% libc-free C99 using only compiler freestanding headers
//! (`<stdint.h>`, `<stdbool.h>`, `<stddef.h>`), an optional embedded coalescing
//! free-list heap allocator (`U_HEAP_SIZE`), freestanding memory/string/number-
//! formatting helpers, and either the WebAssembly host import
//! `env.u_host_log(ptr, len)` or a weak bare-metal `u_host_log` hook.

use crate::ast::*;
use crate::ownership_checker::DropPlan;
use crate::type_checker::{ResolvedMethod, TryKind, TypeInfo};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreestandingTarget {
    Wasm32,
    BareMetal,
}

#[derive(Debug, Clone)]
pub struct FreestandingConfig {
    pub target: FreestandingTarget,
    pub heap_bytes: usize,
    pub entry_symbol: String,
    pub enable_float_fmt: bool,
    pub closure_env_bytes: usize,
}

impl FreestandingConfig {
    pub fn wasm32() -> Self {
        Self {
            target: FreestandingTarget::Wasm32,
            heap_bytes: 1024 * 1024,
            entry_symbol: "u_main".to_string(),
            enable_float_fmt: true,
            closure_env_bytes: 64,
        }
    }

    pub fn bare_metal(heap_bytes: usize) -> Self {
        Self {
            target: FreestandingTarget::BareMetal,
            heap_bytes,
            entry_symbol: "main".to_string(),
            enable_float_fmt: false,
            closure_env_bytes: 16,
        }
    }
}

impl Default for FreestandingConfig {
    fn default() -> Self {
        Self::wasm32()
    }
}

pub struct WasmCGenerator<'a> {
    type_info: &'a TypeInfo,
    drop_plan: &'a DropPlan,
    config: FreestandingConfig,
    out: String,
    indent: usize,
    tmp_counter: usize,
    box_types: Vec<Type>,
    box_types_seen: HashSet<String>,
    vec_types: Vec<Type>,
    vec_types_seen: HashSet<String>,
    map_types: Vec<(Type, Type)>,
    map_types_seen: HashSet<String>,
    fn_types: Vec<(Vec<Type>, Type)>,
    fn_types_seen: HashSet<String>,
    tuple_types: Vec<Vec<Type>>,
    tuple_types_seen: HashSet<String>,
    pre_stmts: Vec<String>,
    current_actor_state: HashSet<String>,
    current_fn_return: Type,
    current_is_main: bool,
    current_decl_scopes: Vec<HashMap<String, NodeId>>,
    exported_fn_names: HashMap<String, String>,
}

impl<'a> WasmCGenerator<'a> {
    pub fn new(type_info: &'a TypeInfo, drop_plan: &'a DropPlan) -> Self {
        Self::with_config(type_info, drop_plan, FreestandingConfig::wasm32())
    }

    pub fn with_config(
        type_info: &'a TypeInfo,
        drop_plan: &'a DropPlan,
        config: FreestandingConfig,
    ) -> Self {
        Self {
            type_info,
            drop_plan,
            config,
            out: String::new(),
            indent: 0,
            tmp_counter: 0,
            box_types: Vec::new(),
            box_types_seen: HashSet::new(),
            vec_types: Vec::new(),
            vec_types_seen: HashSet::new(),
            map_types: Vec::new(),
            map_types_seen: HashSet::new(),
            fn_types: Vec::new(),
            fn_types_seen: HashSet::new(),
            tuple_types: Vec::new(),
            tuple_types_seen: HashSet::new(),
            pre_stmts: Vec::new(),
            current_actor_state: HashSet::new(),
            current_fn_return: Type::Void,
            current_is_main: false,
            current_decl_scopes: Vec::new(),
            exported_fn_names: HashMap::new(),
        }
    }

    pub fn generate(mut self, program: &Program) -> String {
        for decl in &program.declarations {
            if let Declaration::Function(f) = decl {
                if f.name != "main" && (f.is_export || f.is_no_mangle) {
                    let sym = f.export_name.as_deref().unwrap_or(&f.name).to_string();
                    self.exported_fn_names.insert(f.name.clone(), sym);
                }
            }
        }
        self.collect_generic_types();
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
        self.emit_actor_defs(program);
        self.emit_prototypes(program);
        self.emit_dyn_trait_vtables(program);
        self.emit_closure_trampolines_and_defs(program);
        self.emit_implementations(program);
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

    // ==================== Freestanding Runtime Preamble ====================

    fn emit_preamble(&mut self) {
        let is_bare_metal = self.config.target == FreestandingTarget::BareMetal;
        let header_comment = if is_bare_metal {
            "/* Generated by U-Lang Compiler (Freestanding C99 for bare-metal targets) */\n"
        } else {
            "/* Generated by U-Lang Compiler (Freestanding C99 for wasm32-freestanding) */\n"
        };
        self.out.push_str(header_comment);
        self.out.push_str(
            r#"#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#if defined(__GNUC__) || defined(__clang__)
#define U_UNUSED __attribute__((unused))
#define U_NORETURN __attribute__((noreturn))
#else
#define U_UNUSED
#define U_NORETURN
#endif

"#,
        );

        if is_bare_metal {
            self.out.push_str(
                r#"/* Optional weak host logging hook (safe even with no UART driver linked) */
extern void u_host_log(const char *ptr, uint32_t len) __attribute__((weak));
#define U_HOST_LOG(ptr, len) do { if (u_host_log) u_host_log((ptr), (len)); } while (0)

#if defined(__riscv)
#define U_TRAP() do { __asm__ volatile("ebreak"); for (;;) {} } while (0)
#else
#define U_TRAP() __builtin_trap()
#endif

"#,
            );
        } else {
            self.out.push_str(
                r#"/* Host-provided UTF-8 logging import */
__attribute__((import_module("env"), import_name("u_host_log")))
extern void u_host_log(const char* ptr, uint32_t len);
#define U_HOST_LOG(ptr, len) u_host_log((ptr), (len))

#define U_TRAP() __builtin_trap()

"#,
            );
        }

        self.out.push_str(
            r#"/* Freestanding memory & string primitives */
U_UNUSED static inline void* u_memcpy(void* dst, const void* src, size_t n) {
    uint8_t* d = (uint8_t*)dst;
    const uint8_t* s = (const uint8_t*)src;
    for (size_t i = 0u; i < n; i++) {
        d[i] = s[i];
    }
    return dst;
}

U_UNUSED static inline void* u_memset(void* dst, int c, size_t n) {
    uint8_t* d = (uint8_t*)dst;
    uint8_t v = (uint8_t)c;
    for (size_t i = 0u; i < n; i++) {
        d[i] = v;
    }
    return dst;
}

U_UNUSED static inline int u_memcmp(const void* a, const void* b, size_t n) {
    const uint8_t* pa = (const uint8_t*)a;
    const uint8_t* pb = (const uint8_t*)b;
    for (size_t i = 0u; i < n; i++) {
        if (pa[i] != pb[i]) {
            return (int)pa[i] - (int)pb[i];
        }
    }
    return 0;
}

U_UNUSED static inline size_t u_strlen(const char* s) {
    if (!s) return 0u;
    size_t n = 0u;
    while (s[n] != '\0') {
        n++;
    }
    return n;
}

U_UNUSED static inline bool u_cstr_eq(const char* a, const char* b) {
    if (a == b) return true;
    if (!a || !b) return false;
    size_t i = 0u;
    while (a[i] != '\0' && b[i] != '\0') {
        if (a[i] != b[i]) return false;
        i++;
    }
    return a[i] == b[i];
}

"#,
        );

        let heap_bytes = self.config.heap_bytes;
        self.out.push_str(&format!(
            "#ifndef U_HEAP_SIZE\n#define U_HEAP_SIZE {}u\n#endif\n\n",
            heap_bytes
        ));

        let closure_env_bytes = self.config.closure_env_bytes;
        self.out.push_str(&format!(
            "#ifndef U_CLOSURE_ENV_BYTES\n#define U_CLOSURE_ENV_BYTES {}u\n#endif\n\n",
            closure_env_bytes
        ));

        let export_alloc = if is_bare_metal {
            ""
        } else {
            "__attribute__((export_name(\"u_alloc\")))\n"
        };
        let export_dealloc = if is_bare_metal {
            ""
        } else {
            "__attribute__((export_name(\"u_dealloc\")))\n"
        };
        let export_heap_reset = if is_bare_metal {
            ""
        } else {
            "__attribute__((export_name(\"u_heap_reset\")))\n"
        };
        let export_check_leaks = if is_bare_metal {
            ""
        } else {
            "__attribute__((export_name(\"u_check_leaks\")))\n"
        };

        if heap_bytes == 0 {
            self.out.push_str(&format!(
                r#"/* Zero-heap configuration: no static SRAM pool emitted */
{export_alloc}U_UNUSED void* u_alloc(size_t n) {{
    (void)n;
    return NULL;
}}

{export_dealloc}U_UNUSED void u_dealloc(void* p) {{
    (void)p;
}}

{export_heap_reset}U_UNUSED void u_heap_reset(void) {{
}}

"#
            ));
        } else {
            self.out.push_str(&format!(
                r#"/* Built-in 8-byte-aligned coalescing free-list allocator */
typedef struct u_blk {{
    size_t size;
    int32_t free;
    int32_t _pad;
    struct u_blk* next;
}} u_blk_t;

#ifdef U_CHECK_LEAKS
#define U_BLK_MAGIC_LIVE ((int32_t)0x554C4D45)
#define U_BLK_MAGIC_FREE ((int32_t)0x46524545)
static int64_t u__live_allocs = 0;
static int64_t u__live_bytes = 0;
static uint64_t u__total_allocs = 0u;
static uint64_t u__total_frees = 0u;
static int64_t u__peak_live_allocs = 0;
static int64_t u__peak_live_bytes = 0;
static inline void u__record_alloc(size_t sz) {{
    u__live_allocs++;
    u__total_allocs++;
    u__live_bytes += (int64_t)sz;
    if (u__live_allocs > u__peak_live_allocs) u__peak_live_allocs = u__live_allocs;
    if (u__live_bytes > u__peak_live_bytes) u__peak_live_bytes = u__live_bytes;
}}
static inline void u__record_free(size_t sz) {{
    u__live_allocs--;
    u__total_frees++;
    u__live_bytes -= (int64_t)sz;
}}
#endif

static uint8_t u_wasm_heap[U_HEAP_SIZE] __attribute__((aligned(8)));
static u_blk_t* u_heap_head = NULL;

static inline void u_heap_init(void) {{
    if (sizeof(u_wasm_heap) <= sizeof(u_blk_t)) {{
        u_heap_head = NULL;
        return;
    }}
    u_heap_head = (u_blk_t*)u_wasm_heap;
    u_heap_head->size = sizeof(u_wasm_heap) - sizeof(u_blk_t);
    u_heap_head->free = 1;
#ifdef U_CHECK_LEAKS
    u_heap_head->_pad = U_BLK_MAGIC_FREE;
#else
    u_heap_head->_pad = 0;
#endif
    u_heap_head->next = NULL;
}}

{export_alloc}void* u_alloc(size_t n) {{
    if (u_heap_head == NULL) {{
        u_heap_init();
    }}
    if (n == 0u) {{
        n = 8u;
    }}
    size_t aligned = (n + 7u) & ~(size_t)7u;
    if (aligned < n) {{
        return NULL;
    }}
    u_blk_t* blk = u_heap_head;
    u_blk_t* tail = NULL;
    while (blk != NULL) {{
        if (blk->free && blk->size >= aligned) {{
            if (blk->size - aligned >= sizeof(u_blk_t) + 8u) {{
                u_blk_t* rem = (u_blk_t*)((uint8_t*)(blk + 1) + aligned);
                rem->size = blk->size - aligned - sizeof(u_blk_t);
                rem->free = 1;
#ifdef U_CHECK_LEAKS
                rem->_pad = U_BLK_MAGIC_FREE;
#else
                rem->_pad = 0;
#endif
                rem->next = blk->next;
                blk->size = aligned;
                blk->next = rem;
            }}
            blk->free = 0;
#ifdef U_CHECK_LEAKS
            blk->_pad = U_BLK_MAGIC_LIVE;
            u__record_alloc(blk->size);
#endif
            return (void*)(blk + 1);
        }}
        tail = blk;
        blk = blk->next;
    }}
    (void)tail;
#ifdef __wasm__
    if (aligned <= ~(size_t)0u - sizeof(u_blk_t)) {{
        size_t needed = aligned + sizeof(u_blk_t);
        size_t pages = (needed <= ~(size_t)0u - 65535u)
            ? ((needed + 65535u) / 65536u)
            : 0u;
        if (pages > 0u && pages <= (size_t)0x7fffffffu) {{
            int32_t prev = (int32_t)__builtin_wasm_memory_grow(0, pages);
            if (prev >= 0) {{
                size_t grow_bytes = pages * 65536u;
                u_blk_t* grown = (u_blk_t*)(uintptr_t)((size_t)prev * 65536u);
                grown->size = grow_bytes - sizeof(u_blk_t);
                grown->free = 1;
#ifdef U_CHECK_LEAKS
                grown->_pad = U_BLK_MAGIC_FREE;
#else
                grown->_pad = 0;
#endif
                grown->next = NULL;
                if (tail != NULL) {{
                    tail->next = grown;
                }} else {{
                    u_heap_head = grown;
                }}
                if (grown->size - aligned >= sizeof(u_blk_t) + 8u) {{
                    u_blk_t* rem = (u_blk_t*)((uint8_t*)(grown + 1) + aligned);
                    rem->size = grown->size - aligned - sizeof(u_blk_t);
                    rem->free = 1;
#ifdef U_CHECK_LEAKS
                    rem->_pad = U_BLK_MAGIC_FREE;
#else
                    rem->_pad = 0;
#endif
                    rem->next = NULL;
                    grown->size = aligned;
                    grown->next = rem;
                }}
                grown->free = 0;
#ifdef U_CHECK_LEAKS
                grown->_pad = U_BLK_MAGIC_LIVE;
                u__record_alloc(grown->size);
#endif
                return (void*)(grown + 1);
            }}
        }}
    }}
#endif
    return NULL;
}}

{export_dealloc}void u_dealloc(void* p) {{
    if (p == NULL) {{
        return;
    }}
#ifdef U_CHECK_LEAKS
    if ((((uintptr_t)p) & (uintptr_t)7u) != 0u) {{
        static const char u__align_msg[] = "[U_CHECK_LEAKS] U_LEAK_DETECTED: misaligned pointer in u_dealloc\n";
        U_HOST_LOG(u__align_msg, (uint32_t)(sizeof(u__align_msg) - 1u));
        U_TRAP();
    }}
#endif
    u_blk_t* hdr = ((u_blk_t*)p) - 1;
#ifdef U_CHECK_LEAKS
    if (hdr->free || hdr->_pad != U_BLK_MAGIC_LIVE) {{
        static const char u__df_msg[] = "[U_CHECK_LEAKS] U_LEAK_DETECTED: double or invalid free in u_dealloc\n";
        U_HOST_LOG(u__df_msg, (uint32_t)(sizeof(u__df_msg) - 1u));
        U_TRAP();
    }}
    hdr->_pad = U_BLK_MAGIC_FREE;
    u__record_free(hdr->size);
#endif
    hdr->free = 1;
    u_blk_t* blk = u_heap_head;
    while (blk != NULL && blk->next != NULL) {{
        if (blk->free && blk->next->free &&
            (uint8_t*)(blk + 1) + blk->size == (uint8_t*)blk->next) {{
            blk->size += sizeof(u_blk_t) + blk->next->size;
            blk->next = blk->next->next;
        }} else {{
            blk = blk->next;
        }}
    }}
}}

{export_heap_reset}void u_heap_reset(void) {{
#ifdef U_CHECK_LEAKS
    u__live_allocs = 0;
    u__live_bytes = 0;
    u__total_allocs = 0u;
    u__total_frees = 0u;
    u__peak_live_allocs = 0;
    u__peak_live_bytes = 0;
#endif
    u_heap_init();
}}

"#
            ));
        }

        self.out.push_str(
            r#"/* Freestanding logging helpers via U_HOST_LOG */
U_UNUSED static inline void u_print_str(const char* s) {
    if (!s) {
        U_HOST_LOG("(null)", 6u);
        return;
    }
    U_HOST_LOG(s, (uint32_t)u_strlen(s));
}

U_UNUSED U_NORETURN static inline void u_wasm_trap(const char* msg) {
    u_print_str(msg);
    U_TRAP();
}

U_UNUSED static inline void u_print_bool(bool v) {
    if (v) {
        U_HOST_LOG("true", 4u);
    } else {
        U_HOST_LOG("false", 5u);
    }
}

U_UNUSED static inline size_t u_i64_to_buf(int64_t v, char* buf, size_t buf_size) {
    char tmp[24];
    size_t idx = sizeof(tmp);
    bool neg = v < 0;
    uint64_t mag = neg ? ((uint64_t)(-(v + 1)) + 1u) : (uint64_t)v;
    if (mag == 0u) {
        tmp[--idx] = '0';
    } else {
        while (mag > 0u) {
            tmp[--idx] = (char)('0' + (mag % 10u));
            mag /= 10u;
        }
    }
    if (neg) {
        tmp[--idx] = '-';
    }
    size_t len = sizeof(tmp) - idx;
    if (buf_size == 0u) {
        return 0u;
    }
    if (len >= buf_size) {
        len = buf_size - 1u;
    }
    u_memcpy(buf, &tmp[idx], len);
    buf[len] = '\0';
    return len;
}

U_UNUSED static inline size_t u_u64_to_buf(uint64_t v, char* buf, size_t buf_size) {
    char tmp[24];
    size_t idx = sizeof(tmp);
    if (v == 0u) {
        tmp[--idx] = '0';
    } else {
        while (v > 0u) {
            tmp[--idx] = (char)('0' + (v % 10u));
            v /= 10u;
        }
    }
    size_t len = sizeof(tmp) - idx;
    if (buf_size == 0u) {
        return 0u;
    }
    if (len >= buf_size) {
        len = buf_size - 1u;
    }
    u_memcpy(buf, &tmp[idx], len);
    buf[len] = '\0';
    return len;
}

U_UNUSED static inline void u_print_i64(int64_t v) {
    char buf[32];
    size_t len = u_i64_to_buf(v, buf, sizeof(buf));
    U_HOST_LOG(buf, (uint32_t)len);
}

U_UNUSED static inline void u_print_u64(uint64_t v) {
    char buf[32];
    size_t len = u_u64_to_buf(v, buf, sizeof(buf));
    U_HOST_LOG(buf, (uint32_t)len);
}

"#,
        );

        if heap_bytes > 0 {
            self.out.push_str(&format!(
                r#"#ifdef U_CHECK_LEAKS
{export_check_leaks}U_UNUSED int32_t u_check_leaks(void) {{
    if (u__live_allocs != 0 || u__live_bytes != 0 || u__total_allocs != u__total_frees) {{
        u_print_str("[U_CHECK_LEAKS] U_LEAK_DETECTED: ");
        u_print_i64(u__live_allocs);
        u_print_str(" live allocation(s), ");
        u_print_i64(u__live_bytes);
        u_print_str(" live byte(s) not freed (total allocs=");
        u_print_u64(u__total_allocs);
        u_print_str(", frees=");
        u_print_u64(u__total_frees);
        u_print_str(", peak_allocs=");
        u_print_i64(u__peak_live_allocs);
        u_print_str(", peak_bytes=");
        u_print_i64(u__peak_live_bytes);
        u_print_str(")\n");
        return 99;
    }}
    return 0;
}}
#ifdef __wasi__
__attribute__((destructor))
static void u__check_leaks_dtor(void) {{
    if (u_check_leaks() != 0) {{
        U_TRAP();
    }}
}}
#endif
#endif

"#
            ));
        }

        self.out.push_str(
            r#"U_UNUSED static inline size_t u_char_to_utf8(uint32_t c, char out[5]) {
    if (c <= 0x7Fu) {
        out[0] = (char)c;
        out[1] = '\0';
        return 1u;
    } else if (c <= 0x7FFu) {
        out[0] = (char)(0xC0u | (c >> 6));
        out[1] = (char)(0x80u | (c & 0x3Fu));
        out[2] = '\0';
        return 2u;
    } else if (c <= 0xFFFFu) {
        out[0] = (char)(0xE0u | (c >> 12));
        out[1] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        out[2] = (char)(0x80u | (c & 0x3Fu));
        out[3] = '\0';
        return 3u;
    } else if (c <= 0x10FFFFu) {
        out[0] = (char)(0xF0u | (c >> 18));
        out[1] = (char)(0x80u | ((c >> 12) & 0x3Fu));
        out[2] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        out[3] = (char)(0x80u | (c & 0x3Fu));
        out[4] = '\0';
        return 4u;
    }
    out[0] = '\0';
    return 0u;
}

U_UNUSED static inline void u_print_char(uint32_t c) {
    char buf[5];
    size_t len = u_char_to_utf8(c, buf);
    U_HOST_LOG(buf, (uint32_t)len);
}

U_UNUSED static inline void u_print_i32(int32_t v) {
    u_print_i64((int64_t)v);
}

"#,
        );

        if self.config.enable_float_fmt {
            self.out.push_str(
                r#"U_UNUSED static inline void u_print_f64(double v) {
    if (v != v) {
        U_HOST_LOG("NaN", 3u);
        return;
    }
    char buf[48];
    size_t pos = 0u;
    if (v < 0.0) {
        buf[pos++] = '-';
        v = -v;
    }
    if (v > 9007199254740992.0) {
        if (pos > 0u) {
            U_HOST_LOG("-inf", 4u);
        } else {
            U_HOST_LOG("inf", 3u);
        }
        return;
    }
    uint64_t int_part = (uint64_t)v;
    double frac = v - (double)int_part;
    uint64_t scaled = (uint64_t)(frac * 1000000.0 + 0.5);
    if (scaled >= 1000000u) {
        int_part += 1u;
        scaled -= 1000000u;
    }
    char digits[24];
    size_t dlen = 0u;
    if (int_part == 0u) {
        digits[dlen++] = '0';
    } else {
        while (int_part > 0u) {
            digits[dlen++] = (char)('0' + (int_part % 10u));
            int_part /= 10u;
        }
    }
    while (dlen > 0u) {
        buf[pos++] = digits[--dlen];
    }
    if (scaled > 0u) {
        buf[pos++] = '.';
        char fbuf[6];
        for (size_t i = 6u; i > 0u; i--) {
            fbuf[i - 1u] = (char)('0' + (scaled % 10u));
            scaled /= 10u;
        }
        size_t flen = 6u;
        while (flen > 0u && fbuf[flen - 1u] == '0') {
            flen--;
        }
        for (size_t i = 0u; i < flen; i++) {
            buf[pos++] = fbuf[i];
        }
    }
    U_HOST_LOG(buf, (uint32_t)pos);
}

"#,
            );
        } else {
            self.out.push_str(
                r#"/* Float formatting disabled (enable_float_fmt = false) */
U_UNUSED static inline void u_print_f64(double v) {
    (void)v;
    U_HOST_LOG("<f64>", 5u);
}

"#,
            );
        }

        self.out.push_str(
            r#"U_UNUSED static inline void u_print_ptr(const void* p) {
    uintptr_t addr = (uintptr_t)p;
    char buf[20];
    buf[0] = '0';
    buf[1] = 'x';
    size_t pos = 2u;
    const char* hex = "0123456789abcdef";
    bool started = false;
    for (int shift = (int)(sizeof(uintptr_t) * 8u) - 4; shift >= 0; shift -= 4) {
        uint32_t nib = (uint32_t)((addr >> (unsigned)shift) & 0xfu);
        if (nib != 0u || started || shift == 0) {
            buf[pos++] = hex[nib];
            started = true;
        }
    }
    U_HOST_LOG(buf, (uint32_t)pos);
}

/* Owned heap string type */
typedef struct {
    char* data;
    size_t len;
} u_string_t;

U_UNUSED static inline u_string_t u_string_from(const char* s) {
    size_t len = s ? u_strlen(s) : 0u;
    char* buf = (char*)u_alloc(len + 1u);
    if (len > 0u) {
        u_memcpy(buf, s, len);
    }
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

U_UNUSED static inline u_string_t u_string_clone(const u_string_t* s) {
    size_t len = (s && s->data) ? s->len : 0u;
    char* buf = (char*)u_alloc(len + 1u);
    if (len > 0u) {
        u_memcpy(buf, s->data, len);
    }
    buf[len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = len;
    return out;
}

U_UNUSED static inline u_string_t u_string_concat(const u_string_t* a, const u_string_t* b) {
    size_t la = (a && a->data) ? a->len : 0u;
    size_t lb = (b && b->data) ? b->len : 0u;
    char* buf = (char*)u_alloc(la + lb + 1u);
    if (la > 0u) {
        u_memcpy(buf, a->data, la);
    }
    if (lb > 0u) {
        u_memcpy(buf + la, b->data, lb);
    }
    buf[la + lb] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = la + lb;
    return out;
}

U_UNUSED static inline int64_t u_string_len(const u_string_t* s) {
    return (s && s->data) ? (int64_t)s->len : 0;
}

U_UNUSED static inline int32_t u_str_byte_at(const u_string_t* s, int64_t idx) {
    if (!s || !s->data || idx < 0 || (size_t)idx >= s->len) return -1;
    return (int32_t)(uint8_t)s->data[idx];
}

U_UNUSED static inline int64_t u_str_utf8_len(const u_string_t* s) {
    if (!s || !s->data || s->len == 0u) return 0;
    int64_t count = 0;
    for (size_t i = 0u; i < s->len; i++) {
        if (((uint8_t)s->data[i] & 0xC0u) != 0x80u) count++;
    }
    return count;
}

U_UNUSED static inline bool u_string_eq(const u_string_t* a, const u_string_t* b) {
    if (!a || !b) return a == b;
    if (a->len != b->len) return false;
    if (a->len == 0u) return true;
    return u_memcmp(a->data, b->data, a->len) == 0;
}

U_UNUSED static inline void u_string_drop(u_string_t* s) {
    if (s && s->data) {
        u_dealloc(s->data);
        s->data = NULL;
        s->len = 0u;
    }
}

U_UNUSED static inline void u_string_append_str(u_string_t* acc, const u_string_t* piece) {
    if (!acc || !piece || !piece->data || piece->len == 0u) return;
    u_string_t next = u_string_concat(acc, piece);
    u_string_drop(acc);
    *acc = next;
}

U_UNUSED static inline void u_string_append_cstr(u_string_t* acc, const char* s) {
    if (!acc || !s) return;
    size_t slen = u_strlen(s);
    if (slen == 0u) return;
    size_t alen = acc->data ? acc->len : 0u;
    char* buf = (char*)u_alloc(alen + slen + 1u);
    if (alen > 0u) u_memcpy(buf, acc->data, alen);
    u_memcpy(buf + alen, s, slen);
    buf[alen + slen] = '\0';
    u_string_drop(acc);
    acc->data = buf;
    acc->len = alen + slen;
}

U_UNUSED static inline void u_print_string(const u_string_t* s) {
    if (s && s->data) {
        U_HOST_LOG(s->data, (uint32_t)s->len);
    } else {
        U_HOST_LOG("", 0u);
    }
}

/* Freestanding string formatting, slicing, searching & parsing helpers */
U_UNUSED static inline u_string_t u_int_to_string(int64_t n) {
    char buf[32];
    u_i64_to_buf(n, buf, sizeof(buf));
    return u_string_from(buf);
}

U_UNUSED static inline u_string_t u_uint_to_string(uint64_t n) {
    char buf[32];
    u_u64_to_buf(n, buf, sizeof(buf));
    return u_string_from(buf);
}

U_UNUSED static inline u_string_t u_char_to_string(uint32_t c) {
    char buf[5];
    size_t len = u_char_to_utf8(c, buf);
    char* dst = (char*)u_alloc(len + 1u);
    if (len > 0u) {
        u_memcpy(dst, buf, len);
    }
    dst[len] = '\0';
    u_string_t out;
    out.data = dst;
    out.len = len;
    return out;
}

"#,
        );

        if self.config.enable_float_fmt {
            self.out.push_str(
                r#"U_UNUSED static inline u_string_t u_float_to_string(double v) {
    if (v != v) {
        return u_string_from("NaN");
    }
    char buf[64];
    size_t pos = 0u;
    if (v < 0.0) {
        buf[pos++] = '-';
        v = -v;
    }
    if (v > 9007199254740992.0) {
        return u_string_from(pos > 0u ? "-inf" : "inf");
    }
    uint64_t int_part = (uint64_t)v;
    double frac = v - (double)int_part;
    uint64_t scaled = (uint64_t)(frac * 1000000.0 + 0.5);
    if (scaled >= 1000000u) {
        int_part += 1u;
        scaled -= 1000000u;
    }
    char digits[24];
    size_t dlen = 0u;
    if (int_part == 0u) {
        digits[dlen++] = '0';
    } else {
        while (int_part > 0u) {
            digits[dlen++] = (char)('0' + (int_part % 10u));
            int_part /= 10u;
        }
    }
    while (dlen > 0u) {
        buf[pos++] = digits[--dlen];
    }
    if (scaled > 0u) {
        buf[pos++] = '.';
        char fbuf[6];
        for (size_t i = 6u; i > 0u; i--) {
            fbuf[i - 1u] = (char)('0' + (scaled % 10u));
            scaled /= 10u;
        }
        size_t flen = 6u;
        while (flen > 0u && fbuf[flen - 1u] == '0') {
            flen--;
        }
        for (size_t i = 0u; i < flen; i++) {
            buf[pos++] = fbuf[i];
        }
    }
    buf[pos] = '\0';
    return u_string_from(buf);
}

"#,
            );
        } else {
            self.out.push_str(
                r#"U_UNUSED static inline u_string_t u_float_to_string(double v) {
    (void)v;
    return u_string_from("<f64>");
}

"#,
            );
        }

        self.out.push_str(
            r#"U_UNUSED static inline u_string_t u_str_replace(const u_string_t* s, const u_string_t* from, const u_string_t* to) {
    if (!s || !s->data) return u_string_from("");
    if (!from || !from->data || from->len == 0u) return u_string_clone(s);
    const char* to_data = (to && to->data) ? to->data : "";
    size_t to_len = (to && to->data) ? to->len : 0u;
    size_t count = 0u;
    for (size_t i = 0u; i + from->len <= s->len; ) {
        if (u_memcmp(s->data + i, from->data, from->len) == 0) {
            count++;
            i += from->len;
        } else {
            i++;
        }
    }
    if (count == 0u) return u_string_clone(s);
    size_t out_len = s->len - count * from->len + count * to_len;
    char* buf = (char*)u_alloc(out_len + 1u);
    size_t src = 0u;
    size_t dst = 0u;
    while (src < s->len) {
        if (src + from->len <= s->len && u_memcmp(s->data + src, from->data, from->len) == 0) {
            if (to_len > 0u) u_memcpy(buf + dst, to_data, to_len);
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

U_UNUSED static inline u_string_t u_str_to_upper(const u_string_t* s) {
    if (!s || !s->data || s->len == 0u) return u_string_from("");
    char* buf = (char*)u_alloc(s->len + 1u);
    for (size_t i = 0u; i < s->len; i++) {
        char c = s->data[i];
        buf[i] = (c >= 'a' && c <= 'z') ? (char)(c - ('a' - 'A')) : c;
    }
    buf[s->len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = s->len;
    return out;
}

U_UNUSED static inline u_string_t u_str_to_lower(const u_string_t* s) {
    if (!s || !s->data || s->len == 0u) return u_string_from("");
    char* buf = (char*)u_alloc(s->len + 1u);
    for (size_t i = 0u; i < s->len; i++) {
        char c = s->data[i];
        buf[i] = (c >= 'A' && c <= 'Z') ? (char)(c + ('a' - 'A')) : c;
    }
    buf[s->len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = s->len;
    return out;
}

U_UNUSED static inline u_string_t u_str_slice(const u_string_t* s, int64_t start, int64_t end) {
    if (!s || !s->data) return u_string_from("");
    int64_t len = (int64_t)s->len;
    if (start < 0) start = 0;
    if (end > len) end = len;
    if (start >= end) return u_string_from("");
    size_t out_len = (size_t)(end - start);
    char* buf = (char*)u_alloc(out_len + 1u);
    u_memcpy(buf, s->data + start, out_len);
    buf[out_len] = '\0';
    u_string_t out;
    out.data = buf;
    out.len = out_len;
    return out;
}

U_UNUSED static inline int64_t u_str_find(const u_string_t* h, const u_string_t* n) {
    if (!h || !n) return -1;
    if (n->len == 0u) return 0;
    if (!h->data || !n->data || n->len > h->len) return -1;
    for (size_t i = 0u; i + n->len <= h->len; i++) {
        if (u_memcmp(h->data + i, n->data, n->len) == 0) return (int64_t)i;
    }
    return -1;
}

U_UNUSED static inline bool u_str_contains(const u_string_t* h, const u_string_t* n) {
    if (!h || !n) return false;
    if (n->len == 0u) return true;
    if (!h->data || !n->data || n->len > h->len) return false;
    for (size_t i = 0u; i + n->len <= h->len; i++) {
        if (u_memcmp(h->data + i, n->data, n->len) == 0) return true;
    }
    return false;
}

U_UNUSED static inline bool u_str_starts_with(const u_string_t* s, const u_string_t* p) {
    if (!s || !p) return false;
    if (p->len == 0u) return true;
    if (!s->data || !p->data || p->len > s->len) return false;
    return u_memcmp(s->data, p->data, p->len) == 0;
}

U_UNUSED static inline bool u_str_ends_with(const u_string_t* s, const u_string_t* suf) {
    if (!s || !suf) return false;
    if (suf->len == 0u) return true;
    if (!s->data || !suf->data || suf->len > s->len) return false;
    return u_memcmp(s->data + (s->len - suf->len), suf->data, suf->len) == 0;
}

U_UNUSED static inline bool u__is_ascii_space(char c) {
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

U_UNUSED static inline u_string_t u_str_trim(const u_string_t* s) {
    if (!s || !s->data || s->len == 0u) return u_string_from("");
    size_t start = 0u;
    size_t end = s->len;
    while (start < end && u__is_ascii_space(s->data[start])) start++;
    while (end > start && u__is_ascii_space(s->data[end - 1u])) end--;
    return u_str_slice(s, (int64_t)start, (int64_t)end);
}

static bool u__io_last_ok = true;
U_UNUSED static inline bool u_io_last_ok(void) { return u__io_last_ok; }
/* Actor mailbox timeouts are unsupported on single-threaded freestanding
 * targets (wasm32-freestanding / bare-metal); always return false instead of
 * pretending a timed send or call succeeded. */
U_UNUSED static inline bool u_actor_send_timeout_ms(void* actor, int64_t timeout_ms) {
    (void)actor;
    (void)timeout_ms;
    return false;
}
U_UNUSED static inline bool u_actor_call_timeout_ms(void* actor, int64_t timeout_ms) {
    (void)actor;
    (void)timeout_ms;
    return false;
}

U_UNUSED static inline int64_t u_str_parse_i64(const u_string_t* s) {
    u__io_last_ok = false;
    u_string_t trimmed = u_str_trim(s);
    if (trimmed.len == 0u || !trimmed.data) {
        u_string_drop(&trimmed);
        return 0;
    }
    size_t i = 0u;
    bool neg = false;
    if (trimmed.data[i] == '-') {
        neg = true;
        i++;
    } else if (trimmed.data[i] == '+') {
        i++;
    }
    if (i >= trimmed.len) {
        u_string_drop(&trimmed);
        return 0;
    }
    uint64_t limit = neg ? (uint64_t)9223372036854775808ULL : (uint64_t)9223372036854775807ULL;
    uint64_t acc = 0u;
    for (; i < trimmed.len; i++) {
        char ch = trimmed.data[i];
        if (ch < '0' || ch > '9') {
            u_string_drop(&trimmed);
            return 0;
        }
        uint64_t digit = (uint64_t)(ch - '0');
        if (acc > (limit - digit) / 10u) {
            u_string_drop(&trimmed);
            return 0;
        }
        acc = acc * 10u + digit;
    }
    u_string_drop(&trimmed);
    u__io_last_ok = true;
    if (neg) {
        if (acc == (uint64_t)9223372036854775808ULL) {
            return (int64_t)(-9223372036854775807LL - 1LL);
        }
        return -(int64_t)acc;
    }
    return (int64_t)acc;
}

"#,
        );

        if self.config.enable_float_fmt {
            self.out.push_str(
                r#"U_UNUSED static inline double u_str_parse_f64(const u_string_t* s) {
    u__io_last_ok = false;
    u_string_t trimmed = u_str_trim(s);
    if (trimmed.len == 0u || !trimmed.data) {
        u_string_drop(&trimmed);
        return 0.0;
    }
    size_t i = 0u;
    bool neg = false;
    if (trimmed.data[i] == '-') {
        neg = true;
        i++;
    } else if (trimmed.data[i] == '+') {
        i++;
    }
    double val = 0.0;
    bool has_digits = false;
    while (i < trimmed.len && trimmed.data[i] >= '0' && trimmed.data[i] <= '9') {
        has_digits = true;
        val = val * 10.0 + (double)(trimmed.data[i] - '0');
        i++;
    }
    if (i < trimmed.len && trimmed.data[i] == '.') {
        i++;
        double scale = 0.1;
        while (i < trimmed.len && trimmed.data[i] >= '0' && trimmed.data[i] <= '9') {
            has_digits = true;
            val += (double)(trimmed.data[i] - '0') * scale;
            scale *= 0.1;
            i++;
        }
    }
    if (!has_digits) {
        u_string_drop(&trimmed);
        return 0.0;
    }
    if (i < trimmed.len && (trimmed.data[i] == 'e' || trimmed.data[i] == 'E')) {
        i++;
        bool exp_neg = false;
        if (i < trimmed.len && trimmed.data[i] == '-') {
            exp_neg = true;
            i++;
        } else if (i < trimmed.len && trimmed.data[i] == '+') {
            i++;
        }
        if (i >= trimmed.len || trimmed.data[i] < '0' || trimmed.data[i] > '9') {
            u_string_drop(&trimmed);
            return 0.0;
        }
        int32_t exp_val = 0;
        while (i < trimmed.len && trimmed.data[i] >= '0' && trimmed.data[i] <= '9') {
            if (exp_val < 1000) {
                exp_val = exp_val * 10 + (int32_t)(trimmed.data[i] - '0');
            }
            i++;
        }
        if (exp_val > 308) {
            u_string_drop(&trimmed);
            return 0.0;
        }
        double factor = 1.0;
        double base = exp_neg ? 0.1 : 10.0;
        int32_t e = exp_val;
        while (e > 0) {
            if (e & 1) factor *= base;
            base *= base;
            e >>= 1;
        }
        val *= factor;
    }
    if (i != trimmed.len) {
        u_string_drop(&trimmed);
        return 0.0;
    }
    u_string_drop(&trimmed);
    u__io_last_ok = true;
    return neg ? -val : val;
}

"#,
            );
        } else {
            self.out.push_str(
                r#"U_UNUSED static inline double u_str_parse_f64(const u_string_t* s) {
    (void)s;
    u__io_last_ok = false;
    return 0.0;
}

"#,
            );
        }

        self.out.push_str(
            r#"/* Hash & equality helpers for freestanding HashMap<K, V> */
U_UNUSED static inline uint64_t u_hash_string(const u_string_t* s) {
    uint64_t h = 14695981039346656037ULL;
    if (s && s->data) {
        for (size_t i = 0u; i < s->len; i++) {
            h ^= (uint8_t)s->data[i];
            h *= 1099511628211ULL;
        }
    }
    return h;
}

U_UNUSED static inline uint64_t u_mix_u64(uint64_t x) {
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}

U_UNUSED static inline uint64_t u_hash_i8(const int8_t* v) { return u_mix_u64((uint64_t)(uint8_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_i16(const int16_t* v) { return u_mix_u64((uint64_t)(uint16_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_i32(const int32_t* v) { return u_mix_u64((uint64_t)(uint32_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_i64(const int64_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_u8(const uint8_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_u16(const uint16_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_u32(const uint32_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_u64(const uint64_t* v) { return u_mix_u64(*v); }
U_UNUSED static inline uint64_t u_hash_usize(const size_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_char(const uint32_t* v) { return u_mix_u64((uint64_t)(*v)); }
U_UNUSED static inline uint64_t u_hash_f32(const float* v) {
    float norm = (*v == 0.0f) ? 0.0f : *v;
    uint32_t bits = 0u;
    u_memcpy(&bits, &norm, sizeof(bits));
    return u_mix_u64((uint64_t)bits);
}
U_UNUSED static inline uint64_t u_hash_f64(const double* v) {
    double norm = (*v == 0.0) ? 0.0 : *v;
    uint64_t bits = 0u;
    u_memcpy(&bits, &norm, sizeof(bits));
    return u_mix_u64(bits);
}
U_UNUSED static inline uint64_t u_hash_bool(const bool* v) { return u_mix_u64((uint64_t)(*v ? 1u : 0u)); }
U_UNUSED static inline uint64_t u_hash_str(const char* const* s) {
    uint64_t h = 14695981039346656037ULL;
    if (s && *s) {
        for (const unsigned char* p = (const unsigned char*)(*s); *p; p++) {
            h ^= (uint64_t)(*p);
            h *= 1099511628211ULL;
        }
    }
    return h;
}
U_UNUSED static inline uint64_t u_hash_ptr(void* const* p) {
    return u_mix_u64((uint64_t)(uintptr_t)(p ? *p : NULL));
}

U_UNUSED static inline bool u_eq_i8(const int8_t* a, const int8_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_i16(const int16_t* a, const int16_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_i32(const int32_t* a, const int32_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_i64(const int64_t* a, const int64_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_u8(const uint8_t* a, const uint8_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_u16(const uint16_t* a, const uint16_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_u32(const uint32_t* a, const uint32_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_u64(const uint64_t* a, const uint64_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_usize(const size_t* a, const size_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_char(const uint32_t* a, const uint32_t* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_f32(const float* a, const float* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_f64(const double* a, const double* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_bool(const bool* a, const bool* b) { return *a == *b; }
U_UNUSED static inline bool u_eq_str(const char* const* a, const char* const* b) {
    const char* sa = (a && *a) ? *a : "";
    const char* sb = (b && *b) ? *b : "";
    return u_cstr_eq(sa, sb);
}
U_UNUSED static inline bool u_eq_ptr(void* const* a, void* const* b) {
    return (a ? *a : NULL) == (b ? *b : NULL);
}

"#,
        );
    }

    // ==================== Declarations ====================

    fn emit_const_decls(&mut self, program: &Program) {
        let mut folded: HashMap<String, crate::codegen::c::ConstVal> = HashMap::new();
        for decl in &program.declarations {
            if let Declaration::Const(c) = decl {
                let init = if let Some(val) = crate::codegen::c::eval_const_expr(&c.value, &folded) {
                    let lit = val.to_c_literal(&c.ty);
                    folded.insert(c.name.clone(), val);
                    lit
                } else {
                    self.emit_expr(&c.value)
                };
                let cname = c_ident(&c.name);
                let decl_str = match c.ty {
                    Type::Str => format!("U_UNUSED static const char* const {} = {};", cname, init),
                    _ => format!("U_UNUSED static const {} {} = {};", self.type_to_c(&c.ty), cname, init),
                };
                self.emit_line(&decl_str);
            }
        }
    }

    fn emit_extern_decls(&mut self, program: &Program) {
        for decl in &program.declarations {
            if let Declaration::ExternBlock(eb) = decl {
                for ef in &eb.functions {
                    let ret = self.type_to_c(&ef.return_type);
                    let mut params: Vec<String> = ef
                        .params
                        .iter()
                        .map(|p| self.param_to_c(&c_ident(&p.name), &p.ty))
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
        let tuple_types = self.tuple_types.clone();
        for elems in &tuple_types {
            let m = mangle_type(&Type::Tuple(elems.clone()));
            self.emit_line(&format!("typedef struct u_tup_{0} u_tup_{0};", m));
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
            let env_words = if self.config.closure_env_bytes == 0 {
                "1u"
            } else {
                "(U_CLOSURE_ENV_BYTES + 7u) / 8u"
            };
            self.emit_line(&format!(
                "struct u_fn_{} {{ {} (*call)({}); uint64_t env[{}]; }};",
                m,
                ret_c,
                c_params.join(", "),
                env_words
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
                "struct u_hm_{0}_{1} {{ u_hm_slot_{0}_{1}* slots; size_t len; size_t cap; }};",
                mk, mv
            ));
        }
        if !self.vec_types.is_empty()
            || !self.map_types.is_empty()
            || !self.fn_types.is_empty()
            || !self.tuple_types.is_empty()
        {
            self.out.push('\n');
        }
    }

    fn emit_struct_bodies(&mut self, program: &Program) {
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

        let mut type_decls: HashMap<String, BodyItem> = HashMap::new();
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
            type_decls: &HashMap<String, BodyItem>,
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
                    "U_UNUSED static {} {}({}) {{",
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
                "U_UNUSED static const u_vtbl_{} u_vtbl_{}__{} = {{ {} }};",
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
                        "U_UNUSED static inline u_type_{0} u_clone_{0}(const u_type_{0}* src);",
                        s.name
                    ));
                    self.emit_line(&format!(
                        "U_UNUSED static inline void u_drop_{0}(u_type_{0}* s);",
                        s.name
                    ));
                }
                Declaration::Enum(e) => {
                    self.emit_line(&format!(
                        "U_UNUSED static inline u_type_{0} u_clone_{0}(const u_type_{0}* src);",
                        e.name
                    ));
                    self.emit_line(&format!(
                        "U_UNUSED static inline void u_drop_{0}(u_type_{0}* s);",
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
                "U_UNUSED static inline u_tup_{0} u_tup_clone_{0}(const u_tup_{0}* src);",
                m
            ));
            self.emit_line(&format!(
                "U_UNUSED static inline void u_tup_drop_{0}(u_tup_{0}* t);",
                m
            ));
        }
    }

    fn emit_box_helpers(&mut self) {
        let box_types = self.box_types.clone();
        for inner in box_types {
            let m = mangle_type(&inner);
            let cty = self.type_to_c(&inner);
            self.emit_line(&format!(
                "U_UNUSED static inline {0}* u_box_new_{1}({0} val) {{",
                cty, m
            ));
            self.indent += 1;
            self.emit_line(&format!("{0}* p = ({0}*)u_alloc(sizeof({0}));", cty));
            self.emit_line("*p = val;");
            self.emit_line("return p;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline {0}* u_box_clone_{1}({0}* const* src) {{",
                cty, m
            ));
            self.indent += 1;
            self.emit_line("if (!src || !*src) return NULL;");
            let clone_inner = self.emit_clone_expr("(**src)", &inner);
            self.emit_line(&format!("return u_box_new_{}({});", m, clone_inner));
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_box_drop_{1}({0}** p) {{",
                cty, m
            ));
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

            self.emit_line(&format!(
                "U_UNUSED static inline u_vec_{0} u_vec_new_{0}(void) {{",
                m
            ));
            self.indent += 1;
            self.emit_line(&format!("u_vec_{} v = {{ NULL, 0u, 0u }};", m));
            self.emit_line("return v;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_vec_push_{0}(u_vec_{0}* v, {1} val) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (v->len == v->cap) {");
            self.indent += 1;
            self.emit_line("size_t new_cap = v->cap ? v->cap * 2u : 4u;");
            self.emit_line(&format!(
                "{0}* new_data = ({0}*)u_alloc(new_cap * sizeof({0}));",
                cty
            ));
            self.emit_line(&format!(
                "if (v->len > 0u) u_memcpy(new_data, v->data, v->len * sizeof({}));",
                cty
            ));
            self.emit_line("if (v->data) u_dealloc(v->data);");
            self.emit_line("v->data = new_data;");
            self.emit_line("v->cap = new_cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("v->data[v->len++] = val;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline {1} u_vec_pop_{0}(u_vec_{0}* v) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (v->len == 0u) { u_wasm_trap(\"u runtime panic: pop on empty Vec\"); }");
            self.emit_line("return v->data[--v->len];");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline {1}* u_vec_at_{0}(const u_vec_{0}* v, int64_t idx) {{",
                m, cty
            ));
            self.indent += 1;
            self.emit_line("if (idx < 0 || (size_t)idx >= v->len) { u_wasm_trap(\"u runtime panic: Vec index out of bounds\"); }");
            self.emit_line("return &v->data[(size_t)idx];");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_vec_clear_{0}(u_vec_{0}* v) {{",
                m
            ));
            self.indent += 1;
            if needs_drop {
                self.emit_line("for (size_t i = 0u; i < v->len; i++) {");
                self.indent += 1;
                let dcall = self.emit_drop_call("&v->data[i]", &elem);
                self.emit_line(&dcall);
                self.indent -= 1;
                self.emit_line("}");
            }
            self.emit_line("v->len = 0u;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_vec_drop_{0}(u_vec_{0}* v) {{",
                m
            ));
            self.indent += 1;
            self.emit_line("if (!v) return;");
            self.emit_line(&format!("u_vec_clear_{}(v);", m));
            self.emit_line("if (v->data) { u_dealloc(v->data); v->data = NULL; }");
            self.emit_line("v->cap = 0u;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline u_vec_{0} u_vec_clone_{0}(const u_vec_{0}* src) {{",
                m
            ));
            self.indent += 1;
            self.emit_line(&format!("u_vec_{0} dst = u_vec_new_{0}();", m));
            self.emit_line("for (size_t i = 0u; i < src->len; i++) {");
            self.indent += 1;
            let cloned_elem = self.emit_clone_expr("(src->data[i])", &elem);
            self.emit_line(&format!("u_vec_push_{}(&dst, {});", m, cloned_elem));
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return dst;");
            self.indent -= 1;
            self.emit_line("}\n");
        }
        if self.vec_types_seen.contains("String") {
            self.out.push_str(
                r#"U_UNUSED static inline u_vec_String u_str_split(const u_string_t* s, const u_string_t* sep) {
    u_vec_String out = u_vec_new_String();
    if (!s || !s->data) return out;
    if (!sep || !sep->data || sep->len == 0u) {
        u_vec_push_String(&out, u_string_clone(s));
        return out;
    }
    size_t start = 0u;
    size_t i = 0u;
    while (i + sep->len <= s->len) {
        if (u_memcmp(s->data + i, sep->data, sep->len) == 0) {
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

"#,
            );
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
                Type::USize => ("u_hash_usize", "u_eq_usize"),
                Type::Char => ("u_hash_char", "u_eq_char"),
                Type::F32 => ("u_hash_f32", "u_eq_f32"),
                Type::F64 => ("u_hash_f64", "u_eq_f64"),
                Type::Ptr => ("u_hash_ptr", "u_eq_ptr"),
                ref other => panic!("unsupported HashMap key type in WASM codegen: {other}"),
            };

            self.emit_line(&format!(
                "U_UNUSED static inline u_hm_{0} u_hm_new_{0}(void) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line(&format!("u_hm_{} m = {{ NULL, 0u, 0u }};", tag));
            self.emit_line("return m;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_hm_grow_{0}(u_hm_{0}* m, size_t new_cap) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line(&format!(
                "u_hm_slot_{0}* ns = (u_hm_slot_{0}*)u_alloc(new_cap * sizeof(u_hm_slot_{0}));",
                tag
            ));
            self.emit_line(&format!(
                "u_memset(ns, 0, new_cap * sizeof(u_hm_slot_{}));",
                tag
            ));
            self.emit_line("for (size_t i = 0u; i < m->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[i].state == 1u) {");
            self.indent += 1;
            self.emit_line(&format!(
                "size_t idx = (size_t)({}(&m->slots[i].key) % new_cap);",
                hash_fn
            ));
            self.emit_line("while (ns[idx].state == 1u) idx = (idx + 1u) % new_cap;");
            self.emit_line("ns[idx] = m->slots[i];");
            self.indent -= 1;
            self.emit_line("}");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("if (m->slots) u_dealloc(m->slots);");
            self.emit_line("m->slots = ns;");
            self.emit_line("m->cap = new_cap;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_hm_insert_{0}(u_hm_{0}* m, {1} key, {2} val) {{",
                tag, ck, cv
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0u || (m->len + 1u) * 10u >= m->cap * 7u) {");
            self.indent += 1;
            self.emit_line(&format!(
                "u_hm_grow_{}(m, m->cap ? m->cap * 2u : 8u);",
                tag
            ));
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line(&format!(
                "size_t idx = (size_t)({}(&key) % m->cap);",
                hash_fn
            ));
            self.emit_line("size_t first_tomb = m->cap;");
            self.emit_line("while (m->slots[idx].state != 0u) {");
            self.indent += 1;
            self.emit_line(&format!(
                "if (m->slots[idx].state == 1u && {}(&m->slots[idx].key, &key)) {{",
                eq_fn
            ));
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
            self.emit_line("if (m->slots[idx].state == 2u && first_tomb == m->cap) first_tomb = idx;");
            self.emit_line("idx = (idx + 1u) % m->cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("size_t dst = (first_tomb < m->cap) ? first_tomb : idx;");
            self.emit_line("m->slots[dst].key = key;");
            self.emit_line("m->slots[dst].val = val;");
            self.emit_line("m->slots[dst].state = 1u;");
            self.emit_line("m->len++;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline bool u_hm_contains_{0}(const u_hm_{0}* m, {1} const* key) {{",
                tag, ck
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0u) return false;");
            self.emit_line(&format!(
                "size_t idx = (size_t)({}(key) % m->cap);",
                hash_fn
            ));
            self.emit_line("for (size_t n = 0u; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0u) return false;");
            self.emit_line(&format!(
                "if (m->slots[idx].state == 1u && {}(&m->slots[idx].key, key)) return true;",
                eq_fn
            ));
            self.emit_line("idx = (idx + 1u) % m->cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return false;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline {2} u_hm_get_or_{0}(const u_hm_{0}* m, {1} const* key, {2} def_val) {{",
                tag, ck, cv
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0u) return def_val;");
            self.emit_line(&format!(
                "size_t idx = (size_t)({}(key) % m->cap);",
                hash_fn
            ));
            self.emit_line("for (size_t n = 0u; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0u) return def_val;");
            self.emit_line(&format!(
                "if (m->slots[idx].state == 1u && {}(&m->slots[idx].key, key)) {{",
                eq_fn
            ));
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
            self.emit_line("idx = (idx + 1u) % m->cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return def_val;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline bool u_hm_remove_{0}(u_hm_{0}* m, {1} const* key) {{",
                tag, ck
            ));
            self.indent += 1;
            self.emit_line("if (m->cap == 0u) return false;");
            self.emit_line(&format!(
                "size_t idx = (size_t)({}(key) % m->cap);",
                hash_fn
            ));
            self.emit_line("for (size_t n = 0u; n < m->cap; n++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[idx].state == 0u) return false;");
            self.emit_line(&format!(
                "if (m->slots[idx].state == 1u && {}(&m->slots[idx].key, key)) {{",
                eq_fn
            ));
            self.indent += 1;
            if k_drop {
                let dk = self.emit_drop_call("&m->slots[idx].key", &k);
                self.emit_line(&dk);
            }
            if v_drop {
                let dv = self.emit_drop_call("&m->slots[idx].val", &v);
                self.emit_line(&dv);
            }
            self.emit_line("m->slots[idx].state = 2u;");
            self.emit_line("m->len--;");
            self.emit_line("return true;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("idx = (idx + 1u) % m->cap;");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("return false;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_hm_clear_{0}(u_hm_{0}* m) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line("for (size_t i = 0u; i < m->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (m->slots[i].state == 1u) {");
            self.indent += 1;
            if k_drop {
                let dk = self.emit_drop_call("&m->slots[i].key", &k);
                self.emit_line(&dk);
            }
            if v_drop {
                let dv = self.emit_drop_call("&m->slots[i].val", &v);
                self.emit_line(&dv);
            }
            self.emit_line("m->slots[i].state = 0u;");
            self.indent -= 1;
            self.emit_line("}");
            self.indent -= 1;
            self.emit_line("}");
            self.emit_line("m->len = 0u;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline void u_hm_drop_{0}(u_hm_{0}* m) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line("if (!m) return;");
            self.emit_line(&format!("u_hm_clear_{}(m);", tag));
            self.emit_line("if (m->slots) { u_dealloc(m->slots); m->slots = NULL; }");
            self.emit_line("m->cap = 0u;");
            self.indent -= 1;
            self.emit_line("}");

            self.emit_line(&format!(
                "U_UNUSED static inline u_hm_{0} u_hm_clone_{0}(const u_hm_{0}* src) {{",
                tag
            ));
            self.indent += 1;
            self.emit_line(&format!("u_hm_{0} dst = u_hm_new_{0}();", tag));
            self.emit_line("for (size_t i = 0u; i < src->cap; i++) {");
            self.indent += 1;
            self.emit_line("if (src->slots[i].state == 1u) {");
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
                    "U_UNUSED static inline u_vec_{0} u_hm_keys_{1}(const u_hm_{1}* m) {{",
                    mk, tag
                ));
                self.indent += 1;
                self.emit_line(&format!("u_vec_{0} out = u_vec_new_{0}();", mk));
                self.emit_line("if (!m) return out;");
                self.emit_line("for (size_t i = 0u; i < m->cap; i++) {");
                self.indent += 1;
                self.emit_line("if (m->slots[i].state == 1u) {");
                self.indent += 1;
                let k_val = if k_drop {
                    self.emit_clone_expr("m->slots[i].key", &k)
                } else {
                    "m->slots[i].key".to_string()
                };
                self.emit_line(&format!("u_vec_push_{}(&out, {});", mk, k_val));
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
                    "U_UNUSED static inline u_vec_{0} u_hm_entries_{1}(const u_hm_{1}* m) {{",
                    mp, tag
                ));
                self.indent += 1;
                self.emit_line(&format!("u_vec_{0} out = u_vec_new_{0}();", mp));
                self.emit_line("if (!m) return out;");
                self.emit_line("for (size_t i = 0u; i < m->cap; i++) {");
                self.indent += 1;
                self.emit_line("if (m->slots[i].state == 1u) {");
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
                self.emit_line(&format!("u_vec_push_{}(&out, pair);", mp));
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
                    self.emit_line(&format!(
                        "U_UNUSED static inline u_type_{0} u_clone_{0}(const u_type_{0}* src) {{",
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

                    self.emit_line(&format!(
                        "U_UNUSED static inline void u_drop_{0}(u_type_{0}* s) {{",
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
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            self.emit_line(&format!(
                                "U_UNUSED static inline u_type_{0} u_make_{0}__{1}({2}) {{",
                                e.name,
                                v.name,
                                self.param_to_c("val", pty)
                            ));
                            self.indent += 1;
                            self.emit_line(&format!("u_type_{} e;", e.name));
                            self.emit_line("u_memset(&e, 0, sizeof(e));");
                            self.emit_line(&format!("e.tag = {};", tag));
                            self.emit_line(&format!("e.data.v{} = val;", tag));
                            self.emit_line("return e;");
                            self.indent -= 1;
                            self.emit_line("}");
                        } else {
                            self.emit_line(&format!(
                                "U_UNUSED static inline u_type_{0} u_make_{0}__{1}(void) {{",
                                e.name, v.name
                            ));
                            self.indent += 1;
                            self.emit_line(&format!("u_type_{} e;", e.name));
                            self.emit_line("u_memset(&e, 0, sizeof(e));");
                            self.emit_line(&format!("e.tag = {};", tag));
                            self.emit_line("return e;");
                            self.indent -= 1;
                            self.emit_line("}");
                        }
                    }

                    self.emit_line(&format!(
                        "U_UNUSED static inline u_type_{0} u_clone_{0}(const u_type_{0}* src) {{",
                        e.name
                    ));
                    self.indent += 1;
                    self.emit_line(&format!("u_type_{} dst;", e.name));
                    self.emit_line("u_memset(&dst, 0, sizeof(dst));");
                    self.emit_line("dst.tag = src->tag;");
                    self.emit_line("switch (src->tag) {");
                    self.indent += 1;
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            let cloned =
                                self.emit_clone_expr(&format!("(src->data.v{})", tag), pty);
                            self.emit_line(&format!(
                                "case {}: dst.data.v{} = {}; break;",
                                tag, tag, cloned
                            ));
                        }
                    }
                    self.emit_line("default: break;");
                    self.indent -= 1;
                    self.emit_line("}");
                    self.emit_line("return dst;");
                    self.indent -= 1;
                    self.emit_line("}");

                    self.emit_line(&format!(
                        "U_UNUSED static inline void u_drop_{0}(u_type_{0}* s) {{",
                        e.name
                    ));
                    self.indent += 1;
                    self.emit_line("if (!s) return;");
                    self.emit_line("switch (s->tag) {");
                    self.indent += 1;
                    for (tag, v) in e.variants.iter().enumerate() {
                        if let Some(pty) = &v.payload {
                            if self.type_info.type_needs_drop(pty) {
                                let dcall =
                                    self.emit_drop_call(&format!("&s->data.v{}", tag), pty);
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
                "U_UNUSED static inline u_tup_{0} u_tup_clone_{0}(const u_tup_{0}* src) {{",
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
                "U_UNUSED static inline void u_tup_drop_{0}(u_tup_{0}* t) {{",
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

    fn emit_actor_defs(&mut self, program: &Program) {
        for decl in &program.declarations {
            if let Declaration::Actor(a) = decl {
                self.emit_line(&format!("typedef struct u_actor_{0} {{", a.name));
                self.indent += 1;
                if a.state_vars.is_empty() {
                    self.emit_line("uint8_t _empty;");
                } else {
                    for sv in &a.state_vars {
                        let ty = self
                            .type_info
                            .var_types
                            .get(&sv.id)
                            .cloned()
                            .unwrap_or(Type::I32);
                        self.emit_line(&format!("{};", self.param_to_c(&c_ident(&sv.name), &ty)));
                    }
                }
                self.indent -= 1;
                self.emit_line(&format!("}} u_actor_{};", a.name));

                self.emit_line(&format!(
                    "U_UNUSED static inline u_actor_{0}* u_spawn_{0}(void) {{",
                    a.name
                ));
                self.indent += 1;
                self.emit_line(&format!(
                    "u_actor_{0}* self = (u_actor_{0}*)u_alloc(sizeof(u_actor_{0}));",
                    a.name
                ));
                self.emit_line(&format!("u_memset(self, 0, sizeof(u_actor_{}));", a.name));
                for sv in &a.state_vars {
                    let init = self.emit_expr(&sv.initializer);
                    self.flush_pre_stmts();
                    self.emit_line(&format!("self->{} = {};", c_ident(&sv.name), init));
                }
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
        let mut closures: Vec<&Expression> = Vec::new();
        crate::codegen::c::collect_closures_in_program(program, &mut closures);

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
                    "U_UNUSED static {} u_closure_{}({});",
                    ret_c,
                    cl_expr.id,
                    c_params.join(", ")
                ));
            }
        }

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
                    "U_UNUSED static {} u_tramp_{}({}) {{",
                    ret_c,
                    fn_name,
                    c_params.join(", ")
                ));
                self.indent += 1;
                self.emit_line("(void)__env;");
                let target_c_name = self
                    .exported_fn_names
                    .get(fn_name)
                    .cloned()
                    .unwrap_or_else(|| format!("u_fn_{}", fn_name));
                if sig.return_type == Type::Void {
                    self.emit_line(&format!("{}({});", target_c_name, call_args.join(", ")));
                } else {
                    self.emit_line(&format!(
                        "return {}({});",
                        target_c_name,
                        call_args.join(", ")
                    ));
                }
                self.indent -= 1;
                self.emit_line("}");
            }
        }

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
                "U_UNUSED static {} u_closure_{}({}) {{",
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
                    "u_memcpy(&__env, __raw_env, sizeof(u_env_{}));",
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
                    self.current_actor_state =
                        a.state_vars.iter().map(|sv| sv.name.clone()).collect();
                    for m in &a.methods {
                        self.emit_function(m, Some(&a.name), true);
                    }
                    self.current_actor_state.clear();
                }
                _ => {}
            }
        }
    }

    fn fn_signature(&self, f: &FunctionDecl, owner: Option<&str>, is_actor: bool) -> String {
        if owner.is_none() && f.name == "main" {
            return match self.config.target {
                FreestandingTarget::Wasm32 => format!(
                    "__attribute__((export_name(\"{0}\"))) int32_t {0}(void)",
                    self.config.entry_symbol
                ),
                FreestandingTarget::BareMetal => {
                    format!("int32_t {}(void)", self.config.entry_symbol)
                }
            };
        }
        let ret = self.type_to_c(&f.return_type);
        let c_name = match owner {
            Some(o) if is_actor => format!("u_actor_{}__{}", o, f.name),
            Some(o) => format!("u_method_{}__{}", o, f.name),
            None => format!("u_fn_{}", f.name),
        };
        let mut params = Vec::new();
        if is_actor {
            let o = owner.unwrap();
            params.push(format!("u_actor_{}* self", o));
        }
        for p in &f.params {
            if is_actor && p.is_self {
                continue;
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
        if owner.is_none() && (f.is_export || f.is_no_mangle) {
            let sym = self
                .exported_fn_names
                .get(&f.name)
                .map(String::as_str)
                .unwrap_or_else(|| f.export_name.as_deref().unwrap_or(&f.name));
            return match self.config.target {
                FreestandingTarget::Wasm32 => format!(
                    "__attribute__((export_name(\"{}\"))) {} {}({})",
                    sym, ret, sym, pstr
                ),
                FreestandingTarget::BareMetal => format!("{} {}({})", ret, sym, pstr),
            };
        }
        format!("U_UNUSED static inline {} {}({})", ret, c_name, pstr)
    }

    fn emit_function(&mut self, f: &FunctionDecl, owner: Option<&str>, is_actor: bool) {
        self.current_is_main = owner.is_none() && f.name == "main";
        self.current_fn_return = f.return_type.clone();

        let sig = self.fn_signature(f, owner, is_actor);
        self.emit_line(&format!("{} {{", sig));
        self.indent += 1;
        self.push_decl_scope();

        if is_actor || f.params.iter().any(|p| p.is_self) {
            self.emit_line("(void)self;");
        }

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

        if let Some(drops) = self.drop_plan.block_exit_drops.get(&(f.id, 0)).cloned() {
            self.emit_drops(&drops);
        }

        self.pop_decl_scope();
        if self.current_is_main && f.return_type == Type::Void {
            self.emit_line("return 0;");
        }

        self.indent -= 1;
        self.emit_line("}\n");
        self.current_is_main = false;
    }

    // ==================== Statements ====================

    fn emit_stmt(&mut self, stmt: &Statement) {
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                let ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let cname = c_ident(name);
                let rhs = self.emit_expr(value);
                self.flush_pre_stmts();
                self.bind_var_decl(name, stmt.id);
                self.emit_line(&format!("{} = {};", self.param_to_c(&cname, &ty), rhs));
                self.emit_line(&format!("(void){};", cname));
                if self.type_info.type_needs_drop(&ty) {
                    self.emit_drop_flag_decls(name, &cname, &ty);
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
                if let Some((var_name, var_ty)) =
                    self.drop_plan.overwrite_drops.get(&stmt.id).cloned()
                {
                    let cname = c_ident(&var_name);
                    let tmp = self.next_tmp("rhs");
                    let rhs = self.emit_expr(value);
                    self.flush_pre_stmts();
                    self.emit_line(&format!("{} = {};", self.param_to_c(&tmp, &var_ty), rhs));
                    for line in self.emit_var_drop_stmts(&var_name, &cname, &var_ty, false) {
                        self.emit_line(&line);
                    }
                    self.emit_line(&format!("{} = {};", cname, tmp));
                    self.emit_drop_flag_resets(&var_name, &cname);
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
                        self.emit_line(&format!(
                            "{} = {};",
                            self.param_to_c(&tmp, &elem_ty),
                            rhs
                        ));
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
                        self.emit_line(&format!(
                            "(*u_vec_at_{}({}, {})) = {};",
                            m, v_code, i_code, rhs
                        ));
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
                        if let ExprKind::Ident(var_name) = &target.kind {
                            if let Some(ty) = target_ty.as_ref() {
                                if self.type_info.type_needs_drop(ty)
                                    && !self.current_actor_state.contains(var_name)
                                {
                                    let cname = c_ident(var_name);
                                    self.emit_drop_flag_resets(var_name, &cname);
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
                self.emit_line(&format!("if ({}) {{", cond));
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
                let has_guard = arms.iter().any(|a| a.guard.is_some());
                let scr_ty = self
                    .type_info
                    .expr_types
                    .get(&scrutinee.id)
                    .cloned()
                    .unwrap_or(Type::I32);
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
                    if has_guard {
                        let matched = self.next_tmp("matched");
                        self.emit_line(&format!("bool {} = false;", matched));
                        let mut has_unguarded_wildcard = false;
                        for arm in arms {
                            if matches!(
                                arm.pattern,
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_)
                            ) {
                                continue;
                            }
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            let cond = match &arm.pattern {
                                MatchPattern::Wildcard => "true".to_string(),
                                MatchPattern::Ident(_) => {
                                    self.emit_match_pattern_bindings(
                                        arm.id,
                                        &arm.pattern,
                                        &mtmp,
                                        &scr_ty,
                                        &mut arm_drops,
                                        &mut bind_lines,
                                    );
                                    "true".to_string()
                                }
                                MatchPattern::Literal(lit) => {
                                    let raw = emit_literal_match_cond_wasm(&mtmp, &scr_ty, lit);
                                    strip_outer_parens(&raw).to_string()
                                }
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_) => {
                                    unreachable!()
                                }
                            };
                            if cond == "true" {
                                self.emit_line(&format!("if (!{}) {{", matched));
                            } else {
                                self.emit_line(&format!("if (!{} && ({})) {{", matched, cond));
                            }
                            self.indent += 1;
                            for line in bind_lines {
                                self.emit_line(&line);
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if let Some(guard) = &arm.guard {
                                let guard_val = self.emit_expr(guard);
                                self.flush_pre_stmts();
                                self.emit_line(&format!("if ({}) {{", guard_val));
                                self.indent += 1;
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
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
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                            }
                            self.pop_decl_scope();
                            self.indent -= 1;
                            self.emit_line("}");
                            if cond == "true" && arm.guard.is_none() {
                                has_unguarded_wildcard = true;
                                break;
                            }
                        }
                        if drop_owned_scr && !has_unguarded_wildcard {
                            self.emit_line(&format!("if (!{}) {{ u_string_drop(&{}); }}", matched, mtmp));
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
                                if drop_owned_scr {
                                    self.emit_line(&format!("u_string_drop(&{});", mtmp));
                                }
                                self.pop_decl_scope();
                                self.indent -= 1;
                                self.emit_line("}");
                                emitted_else = true;
                            }
                            MatchPattern::Literal(lit) => {
                                let cond = emit_literal_match_cond_wasm(&mtmp, &scr_ty, lit);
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
                    if has_guard {
                        let matched = self.next_tmp("matched");
                        self.emit_line(&format!("bool {} = false;", matched));
                        let mut has_unguarded_wildcard = false;
                        for arm in arms {
                            let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                            let is_catch_all = cond == "true";
                            if is_catch_all {
                                self.emit_line(&format!("if (!{}) {{", matched));
                            } else {
                                self.emit_line(&format!("if (!{} && ({})) {{", matched, cond));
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
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if let Some(guard) = &arm.guard {
                                let guard_val = self.emit_expr(guard);
                                self.flush_pre_stmts();
                                self.emit_line(&format!("if ({}) {{", guard_val));
                                self.indent += 1;
                                self.emit_line(&format!("{} = true;", matched));
                                if drop_tuple_scr {
                                    let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                    self.emit_line(&dcall);
                                }
                                for s in &arm.body {
                                    self.emit_stmt(s);
                                }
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
                                if !block_drops.is_empty() {
                                    self.emit_drops(&block_drops);
                                }
                                self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                            }
                            self.pop_decl_scope();
                            self.indent -= 1;
                            self.emit_line("}");
                            if is_catch_all && arm.guard.is_none() {
                                has_unguarded_wildcard = true;
                                break;
                            }
                        }
                        if drop_tuple_scr && !has_unguarded_wildcard {
                            let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                            self.emit_line(&format!("if (!{}) {{ {} }}", matched, dcall));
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

                if has_guard {
                    let matched = self.next_tmp("matched");
                    self.emit_line(&format!("bool {} = false;", matched));
                    let mut has_unguarded_wildcard = false;
                    for arm in arms {
                        if matches!(arm.pattern, MatchPattern::Literal(_) | MatchPattern::Tuple(_))
                        {
                            continue;
                        }
                        self.push_decl_scope();
                        let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                        let mut arm_drops = Vec::new();
                        let mut bind_lines = Vec::new();
                        let mut drop_mtmp_on_match = false;
                        let mut is_catch_all = false;
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                self.emit_line(&format!("if (!{}) {{", matched));
                                is_catch_all = true;
                                drop_mtmp_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Ident(_) => {
                                self.emit_line(&format!("if (!{}) {{", matched));
                                is_catch_all = true;
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                drop_mtmp_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Variant { binding, .. } => {
                                let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                                self.emit_line(&format!(
                                    "if (!{} && ({} == {})) {{",
                                    matched, tag_expr, tag
                                ));
                                if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info)
                                {
                                    if bname != "_" {
                                        self.bind_var_decl(bname, arm.id);
                                        let cb = c_ident(bname);
                                        if is_ref {
                                            bind_lines.push(format!(
                                                "{} = &({}->data.v{});",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            bind_lines.push(format!("(void){};", cb));
                                        } else {
                                            bind_lines.push(format!(
                                                "{} = {}.data.v{};",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            bind_lines.push(format!("(void){};", cb));
                                            if self.type_info.type_needs_drop(bty) {
                                                bind_lines.push(format!(
                                                    "bool __drop_{0} = true; (void)__drop_{0};",
                                                    cb
                                                ));
                                                if let Some(fields) =
                                                    self.partial_moved_fields_for_decl(arm.id, bname)
                                                {
                                                    for (field_key, _) in fields {
                                                        let flag =
                                                            format!("__drop_{}_{}", cb, field_key);
                                                        bind_lines.push(format!(
                                                            "bool {0} = true; (void){0};",
                                                            flag
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    } else if !is_ref && enum_needs_drop {
                                        drop_mtmp_on_match = true;
                                    }
                                } else if !is_ref && enum_needs_drop {
                                    drop_mtmp_on_match = true;
                                }
                            }
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_) => unreachable!(),
                        }
                        self.indent += 1;
                        for line in bind_lines {
                            self.emit_line(&line);
                        }
                        let block_drops = self
                            .drop_plan
                            .block_exit_drops
                            .get(&(arm.id, 0))
                            .cloned()
                            .unwrap_or_default();
                        if let Some(guard) = &arm.guard {
                            let guard_val = self.emit_expr(guard);
                            self.flush_pre_stmts();
                            self.emit_line(&format!("if ({}) {{", guard_val));
                            self.indent += 1;
                            self.emit_line(&format!("{} = true;", matched));
                            if drop_mtmp_on_match {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                            for s in &arm.body {
                                self.emit_stmt(s);
                            }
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
                            if drop_mtmp_on_match {
                                self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                            }
                            for s in &arm.body {
                                self.emit_stmt(s);
                            }
                            if !block_drops.is_empty() {
                                self.emit_drops(&block_drops);
                            }
                            self.emit_arm_pattern_drops(&arm_drops, &block_drops);
                        }
                        self.pop_decl_scope();
                        self.indent -= 1;
                        self.emit_line("}");
                        if is_catch_all && arm.guard.is_none() {
                            has_unguarded_wildcard = true;
                            break;
                        }
                    }
                    if !has_unguarded_wildcard {
                        self.emit_line(&format!("if (!{}) {{", matched));
                        self.indent += 1;
                        if !is_ref && enum_needs_drop {
                            self.emit_line(&format!("u_drop_{}(&{});", enum_name, mtmp));
                        }
                        self.emit_line(
                            "u_wasm_trap(\"u runtime panic: unmatched enum variant\");",
                        );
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
                    self.emit_line(
                        "default: u_wasm_trap(\"u runtime panic: unmatched enum variant\"); break;",
                    );
                }

                self.indent -= 1;
                self.emit_line("}");
                self.indent -= 1;
                self.emit_line("}");
            }
            StmtKind::While { condition, body } => {
                let cond = self.emit_expr(condition);
                if self.pre_stmts.is_empty() {
                    self.emit_line(&format!("while ({}) {{", cond));
                    self.indent += 1;
                } else {
                    self.emit_line("while (true) {");
                    self.indent += 1;
                    self.flush_pre_stmts();
                    self.emit_line(&format!("if (!({})) break;", cond));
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
                let cvar = c_ident(variable);
                let s_expr = self.emit_expr(start);
                let e_expr = self.emit_expr(end);
                self.flush_pre_stmts();
                let end_tmp = self.next_tmp("end");
                self.emit_line("{");
                self.indent += 1;
                self.emit_line(&format!("{} {} = {};", cty, end_tmp, e_expr));
                self.emit_line(&format!(
                    "for ({0} {1} = {2}; {1} < {3}; {1}++) {{",
                    cty, cvar, s_expr, end_tmp
                ));
                self.indent += 1;
                self.push_decl_scope();
                self.bind_var_decl(variable, stmt.id);
                self.emit_line(&format!("(void){};", cvar));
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
                        self.push_decl_scope();
                        self.bind_var_decl(variable, stmt.id);
                        self.emit_line(&format!("(void){};", cvar));
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) =
                            self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned()
                        {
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
                            "for (size_t {0} = 0u; {0} < {1}->len; {0}++) {{",
                            idx_tmp, it_tmp
                        ));
                        self.indent += 1;
                        self.push_decl_scope();
                        self.bind_var_decl(variable, stmt.id);
                        self.emit_line(&format!(
                            "{} = &({}->data[{}]);",
                            self.param_to_c(&cvar, &item_ty),
                            it_tmp,
                            idx_tmp
                        ));
                        self.emit_line(&format!("(void){};", cvar));
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) =
                            self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned()
                        {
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
                                "for (size_t {0} = 0u; {0} < {1}->len; {0}++) {{",
                                idx_tmp, it_tmp
                            ));
                            self.indent += 1;
                            self.push_decl_scope();
                            self.bind_var_decl(variable, stmt.id);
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
                                "for (size_t {0} = 0u; {0} < {1}.len; {0}++) {{",
                                idx_tmp, it_tmp
                            ));
                            self.indent += 1;
                            self.push_decl_scope();
                            self.bind_var_decl(variable, stmt.id);
                            self.emit_line(&format!(
                                "{} = {}.data[{}];",
                                self.param_to_c(&cvar, &item_ty),
                                it_tmp,
                                idx_tmp
                            ));
                        }
                        self.emit_line(&format!("(void){};", cvar));
                        for s in body {
                            self.emit_stmt(s);
                        }
                        if let Some(drops) =
                            self.drop_plan.block_exit_drops.get(&(stmt.id, 0)).cloned()
                        {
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
                match opt_expr {
                    None => {
                        self.emit_drops(&early_drops);
                        if self.current_is_main {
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
                        let is_main = self.current_is_main;
                        let wrap_main_ret = |expr_str: String| -> String {
                            if is_main && ret_ty != Type::I32 {
                                format!("(int32_t)({})", expr_str)
                            } else {
                                expr_str
                            }
                        };
                        if early_drops.is_empty() {
                            self.emit_line(&format!("return {};", wrap_main_ret(val)));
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
                            self.emit_line(&format!("return {};", wrap_main_ret(tmp)));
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
        format!("__drop_{}_{}", c_ident(var_name), field_key)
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

    fn emit_var_drop_stmts(
        &self,
        var_name: &str,
        cname: &str,
        ty: &Type,
        reset_flag: bool,
    ) -> Vec<String> {
        if let Some(fields) = self.partial_moved_fields_for_var(var_name) {
            let is_tuple = matches!(ty, Type::Tuple(_));
            let mut stmts = Vec::with_capacity(fields.len());
            for (field_key, field_ty) in fields {
                let flag = format!("__drop_{}_{}", cname, field_key);
                let accessor = if is_tuple {
                    format!("&{}.f{}", cname, field_key)
                } else {
                    format!("&{}.{}", cname, c_ident(field_key))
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
            let flag = format!("__drop_{}", cname);
            let dcall = self.emit_drop_call(&format!("&{}", cname), ty);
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
                    format!("self->{}", c_ident(name))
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
                    format!("({})->{}", r, c_ident(field))
                } else {
                    format!("({}).{}", r, c_ident(field))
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
                    Some(Type::I8) => format!("(int8_t)({})", n),
                    Some(Type::I16) => format!("(int16_t)({})", n),
                    Some(Type::U8) if *n >= 0 => format!("(uint8_t)({}u)", n),
                    Some(Type::U16) if *n >= 0 => format!("(uint16_t)({}u)", n),
                    Some(Type::U32) if *n >= 0 => format!("{}u", n),
                    Some(Type::U64) if *n >= 0 => format!("{}ULL", n),
                    Some(Type::U64) => format!("(uint64_t)({}LL)", n),
                    Some(Type::USize) if *n >= 0 => format!("(size_t){}u", n),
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
                Literal::Char(c) => format!("((uint32_t){}u)", *c as u32),
                Literal::Str(s) => format!("\"{}\"", escape_c_string(s)),
                Literal::Null => "NULL".to_string(),
            },
            ExprKind::FormatString { parts } => {
                let acc = self.next_tmp("fstr");
                self.pre_stmts
                    .push(format!("u_string_t {} = u_string_from(\"\");", acc));
                for part in parts {
                    match part {
                        FormatPart::Literal(s) => {
                            if !s.is_empty() {
                                self.pre_stmts.push(format!(
                                    "u_string_append_cstr(&{}, \"{}\");",
                                    acc,
                                    escape_c_string(s)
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
                            self.emit_format_expr_into_buf(&val, &ty, &acc, is_place_expr(e));
                        }
                    }
                }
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
                    return format!("self->{}", c_ident(name));
                }
                let cname = c_ident(name);
                if let Some(moved_var) = self.drop_plan.moved_ident_exprs.get(&expr.id) {
                    let ty = self.type_info.expr_types.get(&expr.id);
                    if ty.map(|t| self.type_info.type_needs_drop(t)).unwrap_or(false) {
                        let cmoved = c_ident(moved_var);
                        return format!("(__drop_{0} = false, {0})", cmoved);
                    }
                }
                cname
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
                let l = self.emit_expr(left);
                let r = self.emit_expr(right);
                format!("({} {} {})", l, op, r)
            }
            ExprKind::Unary { op, operand } => {
                let o = self.emit_expr(operand);
                match op {
                    UnaryOp::Neg => format!("(-({}))", o),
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
            ExprKind::Await(_) => {
                // Freestanding targets (wasm32-freestanding / bare-metal) have no
                // async executor or thread pool. Emit a compile-time C #error and a
                // trap rather than silently evaluating the operand synchronously.
                // (WasmCGenerator::generate returns String, so compile-time rejection
                // is surfaced through the emitted C preprocessor directive.)
                self.pre_stmts.push(
                    "#error \"async/await is not supported on freestanding targets (wasm32-freestanding / bare-metal)\""
                        .to_string(),
                );
                let res_ty = self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Type::Void);
                if res_ty == Type::Void {
                    self.pre_stmts.push(
                        "u_wasm_trap(\"async/await is not supported on freestanding targets\");"
                            .to_string(),
                    );
                    "((void)0)".to_string()
                } else {
                    let tmp = self.next_tmp("await_unsupported");
                    self.pre_stmts
                        .push(format!("{};", self.param_to_c(&tmp, &res_ty)));
                    self.pre_stmts
                        .push(format!("u_memset(&{}, 0, sizeof({}));", tmp, tmp));
                    self.pre_stmts.push(
                        "u_wasm_trap(\"async/await is not supported on freestanding targets\");"
                            .to_string(),
                    );
                    tmp
                }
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
            ExprKind::Cast { expr: inner, ty } => {
                format!("(({})({}))", self.type_to_c(ty), self.emit_expr(inner))
            }
            ExprKind::Match { scrutinee, arms } => {
                let has_guard = arms.iter().any(|a| a.guard.is_some());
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
                    if has_guard {
                        let matched = self.next_tmp("matched");
                        self.pre_stmts.push(format!("    bool {} = false;", matched));
                        for arm in arms {
                            if matches!(
                                arm.pattern,
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_)
                            ) {
                                continue;
                            }
                            self.push_decl_scope();
                            let mut arm_drops = Vec::new();
                            let mut bind_lines = Vec::new();
                            let cond = match &arm.pattern {
                                MatchPattern::Wildcard => "true".to_string(),
                                MatchPattern::Ident(_) => {
                                    self.emit_match_pattern_bindings(
                                        arm.id,
                                        &arm.pattern,
                                        &mtmp,
                                        &scr_ty,
                                        &mut arm_drops,
                                        &mut bind_lines,
                                    );
                                    "true".to_string()
                                }
                                MatchPattern::Literal(lit) => {
                                    let raw = emit_literal_match_cond_wasm(&mtmp, &scr_ty, lit);
                                    strip_outer_parens(&raw).to_string()
                                }
                                MatchPattern::Variant { .. } | MatchPattern::Tuple(_) => {
                                    unreachable!()
                                }
                            };
                            if cond == "true" {
                                self.pre_stmts.push(format!("    if (!{}) {{", matched));
                            } else {
                                self.pre_stmts
                                    .push(format!("    if (!{} && ({})) {{", matched, cond));
                            }
                            for line in bind_lines {
                                self.pre_stmts.push(format!("        {}", line));
                            }
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if let Some(guard) = &arm.guard {
                                let saved_g = std::mem::take(&mut self.pre_stmts);
                                let guard_val = self.emit_expr(guard);
                                let inner_g = std::mem::replace(&mut self.pre_stmts, saved_g);
                                for line in inner_g {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                self.pre_stmts
                                    .push(format!("        if ({}) {{", guard_val));
                                self.pre_stmts
                                    .push(format!("            {} = true;", matched));
                                if drop_owned_scr {
                                    self.pre_stmts
                                        .push(format!("            u_string_drop(&{});", mtmp));
                                }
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
                                for (var_name, ty) in &block_drops {
                                    if self.type_info.type_needs_drop(ty)
                                        && !self.current_actor_state.contains(var_name)
                                    {
                                        let cname = c_ident(var_name);
                                        for line in
                                            self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                for (cname, ty) in &arm_drops {
                                    if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                        for line in
                                            self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                if !arm_drops.is_empty() {
                                    self.pre_stmts.push("        } else {".to_string());
                                    for (cname, ty) in &arm_drops {
                                        for line in
                                            self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                self.pre_stmts.push("        }".to_string());
                            } else {
                                self.pre_stmts.push(format!("        {} = true;", matched));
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
                            }
                            self.pop_decl_scope();
                            self.pre_stmts.push("    }".to_string());
                            if cond == "true" && arm.guard.is_none() {
                                break;
                            }
                        }
                        self.pre_stmts.push(format!("    if (!{}) {{", matched));
                        if drop_owned_scr {
                            self.pre_stmts
                                .push(format!("        u_string_drop(&{});", mtmp));
                        }
                        self.pre_stmts.push(
                            "        u_wasm_trap(\"u runtime panic: unmatched literal\");"
                                .to_string(),
                        );
                        self.pre_stmts.push("    }".to_string());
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
                                if drop_owned_scr {
                                    self.pre_stmts
                                        .push(format!("        u_string_drop(&{});", mtmp));
                                }
                                self.pop_decl_scope();
                                self.pre_stmts.push("    }".to_string());
                                emitted_else = true;
                            }
                            MatchPattern::Literal(lit) => {
                                let cond = emit_literal_match_cond_wasm(&mtmp, &scr_ty, lit);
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
                        self.pre_stmts.push(
                            "        u_wasm_trap(\"u runtime panic: unmatched literal\");"
                                .to_string(),
                        );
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
                    if has_guard {
                        let matched = self.next_tmp("matched");
                        self.pre_stmts.push(format!("    bool {} = false;", matched));
                        for arm in arms {
                            let cond = self.emit_match_pattern_cond(&arm.pattern, &mtmp, &scr_ty);
                            let is_catch_all = cond == "true";
                            if is_catch_all {
                                self.pre_stmts.push(format!("    if (!{}) {{", matched));
                            } else {
                                self.pre_stmts
                                    .push(format!("    if (!{} && ({})) {{", matched, cond));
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
                            let block_drops = self
                                .drop_plan
                                .block_exit_drops
                                .get(&(arm.id, 0))
                                .cloned()
                                .unwrap_or_default();
                            if let Some(guard) = &arm.guard {
                                let saved_g = std::mem::take(&mut self.pre_stmts);
                                let guard_val = self.emit_expr(guard);
                                let inner_g = std::mem::replace(&mut self.pre_stmts, saved_g);
                                for line in inner_g {
                                    self.pre_stmts.push(format!("        {}", line));
                                }
                                self.pre_stmts
                                    .push(format!("        if ({}) {{", guard_val));
                                self.pre_stmts
                                    .push(format!("            {} = true;", matched));
                                if drop_tuple_scr {
                                    let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                    self.pre_stmts.push(format!("            {}", dcall));
                                }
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
                                for (var_name, ty) in &block_drops {
                                    if self.type_info.type_needs_drop(ty)
                                        && !self.current_actor_state.contains(var_name)
                                    {
                                        let cname = c_ident(var_name);
                                        for line in
                                            self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                for (cname, ty) in &arm_drops {
                                    if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                        for line in
                                            self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                if !arm_drops.is_empty() {
                                    self.pre_stmts.push("        } else {".to_string());
                                    for (cname, ty) in &arm_drops {
                                        for line in
                                            self.emit_var_drop_stmts(cname, cname, ty, true)
                                        {
                                            self.pre_stmts.push(format!("            {}", line));
                                        }
                                    }
                                }
                                self.pre_stmts.push("        }".to_string());
                            } else {
                                self.pre_stmts.push(format!("        {} = true;", matched));
                                if drop_tuple_scr {
                                    let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                                    self.pre_stmts.push(format!("        {}", dcall));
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
                            }
                            self.pop_decl_scope();
                            self.pre_stmts.push("    }".to_string());
                            if is_catch_all && arm.guard.is_none() {
                                break;
                            }
                        }
                        self.pre_stmts.push(format!("    if (!{}) {{", matched));
                        if drop_tuple_scr {
                            let dcall = self.emit_drop_call(&format!("&{}", mtmp), &scr_ty);
                            self.pre_stmts.push(format!("        {}", dcall));
                        }
                        self.pre_stmts.push(
                            "        u_wasm_trap(\"u runtime panic: unmatched tuple pattern\");"
                                .to_string(),
                        );
                        self.pre_stmts.push("    }".to_string());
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
                        self.pre_stmts.push(
                            "        u_wasm_trap(\"u runtime panic: unmatched tuple pattern\");"
                                .to_string(),
                        );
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
                if has_guard {
                    let matched = self.next_tmp("matched");
                    self.pre_stmts.push(format!("    bool {} = false;", matched));
                    for arm in arms {
                        if matches!(arm.pattern, MatchPattern::Literal(_) | MatchPattern::Tuple(_))
                        {
                            continue;
                        }
                        self.push_decl_scope();
                        let arm_info = self.type_info.match_arm_info.get(&arm.id).cloned();
                        let mut arm_drops = Vec::new();
                        let mut bind_lines = Vec::new();
                        let mut drop_mtmp_on_match = false;
                        let mut is_catch_all = false;
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                self.pre_stmts.push(format!("    if (!{}) {{", matched));
                                is_catch_all = true;
                                drop_mtmp_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Ident(_) => {
                                self.pre_stmts.push(format!("    if (!{}) {{", matched));
                                is_catch_all = true;
                                self.emit_match_pattern_bindings(
                                    arm.id,
                                    &arm.pattern,
                                    &mtmp,
                                    &scr_ty,
                                    &mut arm_drops,
                                    &mut bind_lines,
                                );
                                drop_mtmp_on_match = !is_ref && enum_needs_drop;
                            }
                            MatchPattern::Variant { binding, .. } => {
                                let tag = arm_info.as_ref().and_then(|(_, t, _)| *t).unwrap_or(0);
                                self.pre_stmts.push(format!(
                                    "    if (!{} && ({} == {})) {{",
                                    matched, tag_expr, tag
                                ));
                                if let (Some(bname), Some((_, _, Some(bty)))) = (binding, &arm_info)
                                {
                                    if bname != "_" {
                                        self.bind_var_decl(bname, arm.id);
                                        let cb = c_ident(bname);
                                        if is_ref {
                                            bind_lines.push(format!(
                                                "{} = &({}->data.v{});",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            bind_lines.push(format!("(void){};", cb));
                                        } else {
                                            bind_lines.push(format!(
                                                "{} = {}.data.v{};",
                                                self.param_to_c(&cb, bty),
                                                mtmp,
                                                tag
                                            ));
                                            bind_lines.push(format!("(void){};", cb));
                                            if self.type_info.type_needs_drop(bty) {
                                                bind_lines.push(format!(
                                                    "bool __drop_{0} = true; (void)__drop_{0};",
                                                    cb
                                                ));
                                                if let Some(fields) =
                                                    self.partial_moved_fields_for_decl(arm.id, bname)
                                                {
                                                    for (field_key, _) in fields {
                                                        let flag =
                                                            format!("__drop_{}_{}", cb, field_key);
                                                        bind_lines.push(format!(
                                                            "bool {0} = true; (void){0};",
                                                            flag
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    } else if !is_ref && enum_needs_drop {
                                        drop_mtmp_on_match = true;
                                    }
                                } else if !is_ref && enum_needs_drop {
                                    drop_mtmp_on_match = true;
                                }
                            }
                            MatchPattern::Literal(_) | MatchPattern::Tuple(_) => unreachable!(),
                        }
                        for line in bind_lines {
                            self.pre_stmts.push(format!("        {}", line));
                        }
                        let block_drops = self
                            .drop_plan
                            .block_exit_drops
                            .get(&(arm.id, 0))
                            .cloned()
                            .unwrap_or_default();
                        if let Some(guard) = &arm.guard {
                            let saved_g = std::mem::take(&mut self.pre_stmts);
                            let guard_val = self.emit_expr(guard);
                            let inner_g = std::mem::replace(&mut self.pre_stmts, saved_g);
                            for line in inner_g {
                                self.pre_stmts.push(format!("        {}", line));
                            }
                            self.pre_stmts
                                .push(format!("        if ({}) {{", guard_val));
                            self.pre_stmts
                                .push(format!("            {} = true;", matched));
                            if drop_mtmp_on_match {
                                self.pre_stmts
                                    .push(format!("            u_drop_{}(&{});", enum_name, mtmp));
                            }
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
                            for (var_name, ty) in &block_drops {
                                if self.type_info.type_needs_drop(ty)
                                    && !self.current_actor_state.contains(var_name)
                                {
                                    let cname = c_ident(var_name);
                                    for line in
                                        self.emit_var_drop_stmts(var_name, &cname, ty, false)
                                    {
                                        self.pre_stmts.push(format!("            {}", line));
                                    }
                                }
                            }
                            for (cname, ty) in &arm_drops {
                                if !block_drops.iter().any(|(n, _)| c_ident(n) == *cname) {
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("            {}", line));
                                    }
                                }
                            }
                            if !arm_drops.is_empty() {
                                self.pre_stmts.push("        } else {".to_string());
                                for (cname, ty) in &arm_drops {
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("            {}", line));
                                    }
                                }
                            }
                            self.pre_stmts.push("        }".to_string());
                        } else {
                            self.pre_stmts.push(format!("        {} = true;", matched));
                            if drop_mtmp_on_match {
                                self.pre_stmts
                                    .push(format!("        u_drop_{}(&{});", enum_name, mtmp));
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
                                    for line in self.emit_var_drop_stmts(cname, cname, ty, true) {
                                        self.pre_stmts.push(format!("        {}", line));
                                    }
                                }
                            }
                        }
                        self.pop_decl_scope();
                        self.pre_stmts.push("    }".to_string());
                        if is_catch_all && arm.guard.is_none() {
                            break;
                        }
                    }
                    self.pre_stmts.push(format!("    if (!{}) {{", matched));
                    if !is_ref && enum_needs_drop {
                        self.pre_stmts
                            .push(format!("        u_drop_{}(&{});", enum_name, mtmp));
                    }
                    self.pre_stmts.push(
                        "        u_wasm_trap(\"u runtime panic: unmatched enum variant\");"
                            .to_string(),
                    );
                    self.pre_stmts.push("    }".to_string());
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
                    self.pre_stmts.push(
                        "        default: u_wasm_trap(\"u runtime panic: unmatched enum variant\"); break;"
                            .to_string(),
                    );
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
                self.pre_stmts.push(format!("if ({}) {{", cond_val));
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
                    format!("({})->{}", r, c_ident(field))
                } else {
                    format!("({}).{}", r, c_ident(field))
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
                for a in args {
                    call_args.push(self.emit_expr(a));
                }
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
                                    format!("self->{}", cname)
                                } else {
                                    cname.clone()
                                };
                                format!(".{} = {}", cname, val)
                            })
                            .collect();
                        self.pre_stmts.push(format!(
                            "{{ u_env_{0} __e = {{ {1} }}; u_memcpy({2}.env, &__e, sizeof(u_env_{0})); }}",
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

    fn emit_call(&mut self, call_id: NodeId, callee: &str, args: &[Expression]) -> String {
        if self.type_info.indirect_calls.contains(&call_id) {
            let fn_var = if self.current_actor_state.contains(callee) {
                format!("self->{}", c_ident(callee))
            } else {
                c_ident(callee)
            };
            let mut call_args = vec![format!("(const void*){}.env", fn_var)];
            for a in args {
                call_args.push(self.emit_expr(a));
            }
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
                    Type::I8 | Type::I16 => format!("u_print_i64((int64_t)({}))", v),
                    Type::I32 => format!("u_print_i32({})", v),
                    Type::I64 => format!("u_print_i64({})", v),
                    Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize => {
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
                        Type::I8 | Type::I16 => format!("u_print_i64((int64_t)(*({})))", v),
                        Type::I32 => format!("u_print_i32(*({}))", v),
                        Type::I64 => format!("u_print_i64(*({}))", v),
                        Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize => {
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
                    Type::I8 | Type::I16 | Type::I64 => format!("u_print_i64((int64_t)({}))", v),
                    Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize => {
                        format!("u_print_u64((uint64_t)({}))", v)
                    }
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
            "string_concat" => format!(
                "u_string_concat({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "string_len" => format!("u_string_len({})", self.emit_expr(&args[0])),
            "str_byte_at" => format!(
                "u_str_byte_at({}, (int64_t)({}))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "str_utf8_len" => format!("u_str_utf8_len({})", self.emit_expr(&args[0])),
            "string_eq" => format!(
                "u_string_eq({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "io_last_ok" => "u_io_last_ok()".to_string(),
            "actor_send_timeout" => format!(
                "u_actor_send_timeout_ms((void*)({}), (int64_t)({}))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "actor_call_timeout" => format!(
                "u_actor_call_timeout_ms((void*)({}), (int64_t)({}))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "int_to_string" => {
                let arg_ty = self
                    .type_info
                    .expr_types
                    .get(&args[0].id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let v = self.emit_expr(&args[0]);
                match arg_ty {
                    Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize => {
                        format!("u_uint_to_string((uint64_t)({}))", v)
                    }
                    _ => format!("u_int_to_string((int64_t)({}))", v),
                }
            }
            "float_to_string" => {
                format!("u_float_to_string((double)({}))", self.emit_expr(&args[0]))
            }
            "str_replace" => format!(
                "u_str_replace({}, {}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1]),
                self.emit_expr(&args[2])
            ),
            "str_to_upper" => format!("u_str_to_upper({})", self.emit_expr(&args[0])),
            "str_to_lower" => format!("u_str_to_lower({})", self.emit_expr(&args[0])),
            "str_parse_f64" => format!("u_str_parse_f64({})", self.emit_expr(&args[0])),
            "str_slice" => format!(
                "u_str_slice({}, (int64_t)({}), (int64_t)({}))",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1]),
                self.emit_expr(&args[2])
            ),
            "str_find" => format!(
                "u_str_find({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "str_contains" => format!(
                "u_str_contains({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "str_starts_with" => format!(
                "u_str_starts_with({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "str_ends_with" => format!(
                "u_str_ends_with({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
            "str_trim" => format!("u_str_trim({})", self.emit_expr(&args[0])),
            "str_parse_i64" => format!("u_str_parse_i64({})", self.emit_expr(&args[0])),
            "str_split" => format!(
                "u_str_split({}, {})",
                self.emit_expr(&args[0]),
                self.emit_expr(&args[1])
            ),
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
                } else if let Some(exported) = self.exported_fn_names.get(callee) {
                    exported.clone()
                } else {
                    format!("u_fn_{}", callee)
                };
                let emitted_args: Vec<String> = args.iter().map(|a| self.emit_expr(a)).collect();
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
                let vptr = self.emit_vec_ptr(receiver);
                match method_name.as_str() {
                    "push" => format!("u_vec_push_{}({}, {})", m, vptr, self.emit_expr(&args[0])),
                    "pop" => format!("u_vec_pop_{}({})", m, vptr),
                    "len" => format!("((int64_t)({})->len)", vptr),
                    "is_empty" => format!("(({})->len == 0u)", vptr),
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
                let mptr = self.emit_vec_ptr(receiver);
                match method_name.as_str() {
                    "insert" => format!(
                        "u_hm_insert_{}({}, {}, {})",
                        tag,
                        mptr,
                        self.emit_expr(&args[0]),
                        self.emit_expr(&args[1])
                    ),
                    "contains_key" => format!(
                        "u_hm_contains_{}({}, {})",
                        tag,
                        mptr,
                        self.emit_expr(&args[0])
                    ),
                    "get_or" => format!(
                        "u_hm_get_or_{}({}, {}, {})",
                        tag,
                        mptr,
                        self.emit_expr(&args[0]),
                        self.emit_expr(&args[1])
                    ),
                    "remove" => format!(
                        "u_hm_remove_{}({}, {})",
                        tag,
                        mptr,
                        self.emit_expr(&args[0])
                    ),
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
                let mut call_args = Vec::new();
                if has_self {
                    let recv_ty = self.type_info.expr_types.get(&receiver.id).cloned();
                    let r = self.emit_expr(receiver);
                    if matches!(recv_ty, Some(Type::Ref { .. } | Type::Box(_))) {
                        call_args.push(r);
                    } else {
                        call_args.push(format!("(&({}))", r));
                    }
                }
                for a in args {
                    call_args.push(self.emit_expr(a));
                }
                format!(
                    "u_method_{}__{}({})",
                    type_name,
                    method_name,
                    call_args.join(", ")
                )
            }
            Some(ResolvedMethod::ActorMethod {
                actor_name,
                method_name,
            }) => {
                let mut call_args = vec![self.emit_expr(receiver)];
                for a in args {
                    call_args.push(self.emit_expr(a));
                }
                format!(
                    "u_actor_{}__{}({})",
                    actor_name,
                    method_name,
                    call_args.join(", ")
                )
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
                for a in args {
                    call_args.push(self.emit_expr(a));
                }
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
                for a in args {
                    call_args.push(self.emit_expr(a));
                }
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
                let raw = emit_literal_match_cond_wasm(scrut_expr, ty, lit);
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
                let piece = self.next_tmp("fp");
                self.pre_stmts.push(format!(
                    "u_string_t {} = u_int_to_string((int64_t)({}));",
                    piece, expr_code
                ));
                self.pre_stmts
                    .push(format!("u_string_append_str(&{}, &{});", buf_var, piece));
                self.pre_stmts.push(format!("u_string_drop(&{});", piece));
            }
            Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize => {
                let piece = self.next_tmp("fp");
                self.pre_stmts.push(format!(
                    "u_string_t {} = u_uint_to_string((uint64_t)({}));",
                    piece, expr_code
                ));
                self.pre_stmts
                    .push(format!("u_string_append_str(&{}, &{});", buf_var, piece));
                self.pre_stmts.push(format!("u_string_drop(&{});", piece));
            }
            Type::Char => {
                let piece = self.next_tmp("fp");
                self.pre_stmts.push(format!(
                    "u_string_t {} = u_char_to_string({});",
                    piece, expr_code
                ));
                self.pre_stmts
                    .push(format!("u_string_append_str(&{}, &{});", buf_var, piece));
                self.pre_stmts.push(format!("u_string_drop(&{});", piece));
            }
            Type::F32 | Type::F64 => {
                let piece = self.next_tmp("fp");
                self.pre_stmts.push(format!(
                    "u_string_t {} = u_float_to_string((double)({}));",
                    piece, expr_code
                ));
                self.pre_stmts
                    .push(format!("u_string_append_str(&{}, &{});", buf_var, piece));
                self.pre_stmts.push(format!("u_string_drop(&{});", piece));
            }
            Type::Bool => {
                self.pre_stmts.push(format!(
                    "u_string_append_cstr(&{}, ({}) ? \"true\" : \"false\");",
                    buf_var, expr_code
                ));
            }
            Type::Str => {
                self.pre_stmts
                    .push(format!("u_string_append_cstr(&{}, {});", buf_var, expr_code));
            }
            Type::OwnedStr => {
                if is_place {
                    self.pre_stmts.push(format!(
                        "u_string_append_str(&{}, &({}));",
                        buf_var, expr_code
                    ));
                } else {
                    let piece = self.next_tmp("fp");
                    self.pre_stmts
                        .push(format!("u_string_t {} = {};", piece, expr_code));
                    self.pre_stmts
                        .push(format!("u_string_append_str(&{}, &{});", buf_var, piece));
                    self.pre_stmts.push(format!("u_string_drop(&{});", piece));
                }
            }
            Type::Ref { inner, .. } if **inner == Type::OwnedStr => {
                self.pre_stmts
                    .push(format!("u_string_append_str(&{}, {});", buf_var, expr_code));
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
                    .push(format!("u_string_append_cstr(&{}, \"(\");", buf_var));
                for (i, elem_ty) in elems.iter().enumerate() {
                    if i > 0 {
                        self.pre_stmts
                            .push(format!("u_string_append_cstr(&{}, \", \");", buf_var));
                    }
                    let field_expr = format!("({}).f{}", base, i);
                    self.emit_format_expr_into_buf(&field_expr, elem_ty, buf_var, true);
                }
                if elems.len() == 1 {
                    self.pre_stmts
                        .push(format!("u_string_append_cstr(&{}, \",\");", buf_var));
                }
                self.pre_stmts
                    .push(format!("u_string_append_cstr(&{}, \")\");", buf_var));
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
            Type::Char => "uint32_t".to_string(),
            Type::F32 => "float".to_string(),
            Type::F64 => "double".to_string(),
            Type::Bool => "bool".to_string(),
            Type::Void => "void".to_string(),
            Type::Str => "const char*".to_string(),
            Type::OwnedStr => "u_string_t".to_string(),
            Type::Ptr => "void*".to_string(),
            Type::Box(inner) => format!("{}*", self.type_to_c(inner)),
            Type::Vec(inner) => format!("u_vec_{}", mangle_type(inner)),
            Type::HashMap(k, v) => format!("u_hm_{}_{}", mangle_type(k), mangle_type(v)),
            Type::Future(_) => "void*".to_string(),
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

    fn emit_line(&mut self, line: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(line);
        self.out.push('\n');
    }
}

fn c_ident(name: &str) -> String {
    match name {
        "auto" | "case" | "char" | "const" | "default" | "do" | "double" | "enum" | "extern"
        | "float" | "goto" | "inline" | "int" | "long" | "register" | "restrict" | "short"
        | "signed" | "sizeof" | "static" | "struct" | "switch" | "typedef" | "union"
        | "unsigned" | "void" | "volatile" => format!("u_kw_{}", name),
        other => other.to_string(),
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
        Type::Char => "char".to_string(),
        Type::F32 => "f32".to_string(),
        Type::F64 => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::Void => "void".to_string(),
        Type::Str => "str".to_string(),
        Type::OwnedStr => "String".to_string(),
        Type::Ptr => "ptr".to_string(),
        Type::Box(inner) => format!("Box_{}", mangle_type(inner)),
        Type::Vec(inner) => format!("Vec_{}", mangle_type(inner)),
        Type::HashMap(k, v) => format!("HM_{}_{}", mangle_type(k), mangle_type(v)),
        Type::Future(inner) => format!("Future_{}", mangle_type(inner)),
        Type::DynTrait(n) => format!("dyn_{}", n),
        Type::Ref {
            mutable: false,
            inner,
        } => format!("ref_{}", mangle_type(inner)),
        Type::Ref {
            mutable: true,
            inner,
        } => format!("mutref_{}", mangle_type(inner)),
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

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else {
            return s;
        };
        let mut depth = 0i32;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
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
        if balanced && depth == 0 {
            s = inner;
        } else {
            return s;
        }
    }
}

fn emit_literal_match_cond_wasm(mtmp: &str, scr_ty: &Type, lit: &Literal) -> String {
    match (scr_ty, lit) {
        (Type::I8, Literal::Int(n)) => format!("({} == (int8_t)({}))", mtmp, n),
        (Type::I16, Literal::Int(n)) => format!("({} == (int16_t)({}))", mtmp, n),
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
        (Type::U8, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == (uint8_t)({}u))", mtmp, n)
            } else {
                "false".to_string()
            }
        }
        (Type::U16, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == (uint16_t)({}u))", mtmp, n)
            } else {
                "false".to_string()
            }
        }
        (Type::U32, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == {}u)", mtmp, n)
            } else {
                "false".to_string()
            }
        }
        (Type::U64, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == {}ULL)", mtmp, n)
            } else {
                "false".to_string()
            }
        }
        (Type::USize, Literal::Int(n)) => {
            if *n >= 0 {
                format!("({} == (size_t){}u)", mtmp, n)
            } else {
                "false".to_string()
            }
        }
        (Type::Char, Literal::Char(c)) => {
            format!("({} == ((uint32_t){}u))", mtmp, *c as u32)
        }
        (Type::Bool, Literal::Bool(b)) => {
            format!("({} == {})", mtmp, if *b { "true" } else { "false" })
        }
        (Type::Str, Literal::Str(s)) => {
            format!("u_cstr_eq({}, \"{}\")", mtmp, escape_c_string(s))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::ownership_checker::OwnershipChecker;
    use crate::parser::Parser;
    use crate::type_checker::TypeChecker;

    fn compile_wasm_c(src: &str) -> String {
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        WasmCGenerator::new(&tinfo, &plan).generate(&prog)
    }

    #[test]
    fn test_wasm_codegen_freestanding_no_libc_headers() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                print("Hello WASM!");
            }
            "#,
        );
        assert!(c.contains("#include <stdint.h>"));
        assert!(c.contains("#include <stdbool.h>"));
        assert!(c.contains("#include <stddef.h>"));
        assert!(!c.contains("<stdio.h>"));
        assert!(!c.contains("<stdlib.h>"));
        assert!(!c.contains("<string.h>"));
        assert!(c.contains("import_module(\"env\"), import_name(\"u_host_log\")"));
        assert!(c.contains("export_name(\"u_main\")"));
        assert!(c.contains("int32_t u_main(void)"));
    }

    #[test]
    fn test_wasm_codegen_owned_string_and_drops() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                let a = string_from("Hello, ");
                let b = string_from("WASM!");
                let msg = string_concat(&a, &b);
                print(&msg);
            }
            "#,
        );
        assert!(c.contains("u_string_from(\"Hello, \")"));
        assert!(c.contains("u_string_concat((&(a)), (&(b)))"));
        assert!(c.contains("u_print_string((&(msg)))"));
        assert!(c.contains("u_string_drop(&msg)"));
        assert!(!c.contains("printf("));
        assert!(!c.contains("malloc("));
        assert!(!c.contains("abort("));
    }

    #[test]
    fn test_wasm_codegen_structs_enums_box_loops_match() {
        let c = compile_wasm_c(
            r#"
            type Point {
                x: i32,
                y: i32,
            }

            enum Status {
                Ok(i32),
                Empty,
            }

            fn add(a: i32, b: i32) -> i32 {
                return a + b;
            }

            fn main() {
                let p = Point { x: 10, y: 20 };
                let b = box_new(p.x + p.y);
                print(*b);

                var sum = 0;
                for i in 5 {
                    if i == 2 {
                        continue;
                    }
                    sum = add(sum, i);
                }
                print(sum);

                let st = Status::Ok(sum);
                match st {
                    Status::Ok(v) => {
                        print(v);
                    }
                    Status::Empty => {
                        print("empty");
                    }
                }
            }
            "#,
        );
        assert!(!c.contains("<stdio.h>"));
        assert!(!c.contains("<stdlib.h>"));
        assert!(!c.contains("<string.h>"));
        assert!(c.contains("u_box_new_i32"));
        assert!(c.contains("u_box_drop_i32"));
        assert!(c.contains("u_make_Status__Ok"));
        assert!(c.contains("u_wasm_trap"));
        assert!(c.contains("export_name(\"u_main\")"));
    }

    fn assert_freestanding_no_libc(c: &str) {
        assert!(c.contains("#include <stdint.h>"));
        assert!(c.contains("#include <stdbool.h>"));
        assert!(c.contains("#include <stddef.h>"));
        assert!(!c.contains("<stdio.h>"));
        assert!(!c.contains("<stdlib.h>"));
        assert!(!c.contains("<string.h>"));
        assert!(!c.contains("abort("));
        assert!(!c.contains("printf("));
        assert!(!c.contains("snprintf("));
        assert!(!c.contains("strtoll("));
        assert!(!c.contains("malloc("));
    }

    #[test]
    fn test_wasm_codegen_try_operator_result_and_option_with_drops() {
        let c = compile_wasm_c(
            r#"
            enum Res {
                Ok(i32),
                Err(String),
            }

            enum Opt {
                Some(i32),
                None,
            }

            fn parse_res(flag: bool) -> Res {
                if flag {
                    return Res::Ok(42);
                }
                return Res::Err(string_from("boom"));
            }

            fn chain_res(flag: bool) -> Res {
                let owned = string_from("must-drop-on-err");
                let v = parse_res(flag)?;
                print(&owned);
                return Res::Ok(v + 1);
            }

            fn maybe_num(flag: bool) -> Opt {
                if flag {
                    return Opt::Some(7);
                }
                return Opt::None;
            }

            fn chain_opt(flag: bool) -> Opt {
                let temp = string_from("drop-on-none");
                let n = maybe_num(flag)?;
                print(&temp);
                return Opt::Some(n * 2);
            }

            fn main() {
                let r = chain_res(true);
                let o = chain_opt(true);
                match r {
                    Res::Ok(v) => { print(v); }
                    Res::Err(e) => { print(&e); }
                }
                match o {
                    Opt::Some(v) => { print(v); }
                    Opt::None => { print(0); }
                }
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("__u_try_"));
        assert!(c.contains("__u_err_"));
        assert!(c.contains("return u_make_Res__Err("));
        assert!(c.contains("return u_make_Opt__None();"));
        // Verify early-exit drops of owned locals on `?`
        assert!(c.contains("if (__drop_owned) { u_string_drop(&owned); }"));
        assert!(c.contains("if (__drop_temp) { u_string_drop(&temp); }"));
    }

    #[test]
    fn test_wasm_codegen_match_and_if_expressions_with_hoisting() {
        let c = compile_wasm_c(
            r#"
            enum Msg {
                Text(String),
                Code(i32),
            }

            fn describe(m: Msg, loud: bool) -> String {
                let bang = string_from("!");
                let label = match m {
                    Msg::Text(s) => if loud {
                        string_concat(&s, &bang)
                    } else {
                        s
                    },
                    Msg::Code(n) => int_to_string(n as i64),
                };
                return label;
            }

            fn main() {
                let a = describe(Msg::Text(string_from("hi")), true);
                let b = describe(Msg::Code(123), false);
                print(&a);
                print(&b);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("__u_mscr_"));
        assert!(c.contains("__u_mres_"));
        assert!(c.contains("__u_ifres_"));
        assert!(c.contains("u_int_to_string("));
        assert!(c.contains("u_wasm_trap(\"u runtime panic: unmatched enum variant\")"));
    }

    #[test]
    fn test_wasm_codegen_foreach_vec_ref_mut_and_value() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                var nums = vec_new<i32>();
                nums.push(1);
                nums.push(2);
                nums.push(3);

                for x in &mut nums {
                    *x = *x * 10;
                }

                var sum = 0;
                for x in &nums {
                    sum = sum + *x;
                }

                var sum2 = 0;
                for v in nums {
                    sum2 = sum2 + v;
                }

                print(sum);
                print(sum2);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        // &mut nums and &nums use pointer iteration with `&(__u_iter->data[__u_idx])`
        assert!(c.contains("->len;"));
        assert!(c.contains("->data["));
        // Place Vec<i32> iteration uses `u_vec_i32 const*`
        assert!(c.contains("u_vec_i32 const*"));
    }

    #[test]
    fn test_wasm_codegen_freestanding_string_helpers() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                let raw = string_from("  alpha,beta,42  ");
                let trimmed = str_trim(&raw);
                let sep = string_from(",");
                let needle = string_from("beta");
                let pref = string_from("alpha");
                let suf = string_from("42");

                let idx = str_find(&trimmed, &needle);
                let has = str_contains(&trimmed, &needle);
                let sw = str_starts_with(&trimmed, &pref);
                let ew = str_ends_with(&trimmed, &suf);
                let sliced = str_slice(&trimmed, 0, 5);
                let num_s = str_slice(&trimmed, 11, 13);
                let parsed = str_parse_i64(&num_s);
                let ok = io_last_ok();
                let formatted = int_to_string(parsed);

                print(idx);
                print(has);
                print(sw);
                print(ew);
                print(&sliced);
                print(parsed);
                print(ok);
                print(&formatted);

                let parts = str_split(&trimmed, &sep);
                for p in &parts {
                    print(p);
                }
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("u_i64_to_buf("));
        assert!(c.contains("u_int_to_string("));
        assert!(c.contains("u_str_slice("));
        assert!(c.contains("u_str_find("));
        assert!(c.contains("u_str_contains("));
        assert!(c.contains("u_str_starts_with("));
        assert!(c.contains("u_str_ends_with("));
        assert!(c.contains("u_str_trim("));
        assert!(c.contains("u_str_parse_i64("));
        assert!(c.contains("u_io_last_ok()"));
        assert!(c.contains("u_str_split("));
    }

    #[test]
    fn test_wasm_codegen_bitwise_literal_match_and_block_exprs() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                let bits = ((0b1100 & 0b1010) | (1 << 4)) ^ (64 >> 2);
                let inv = ~bits;
                let tag = match "GET" {
                    "GET" => {
                        let tmp = string_from("ok");
                        string_len(&tmp)
                    }
                    _ => 0,
                };
                let owned = string_from("hello");
                let res = match &owned {
                    "hello" => if inv != 0 {
                        var acc = tag;
                        acc += 1;
                        acc
                    } else {
                        0
                    },
                    _ => -1,
                };
                print(res);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(!c.contains("strcmp("));
        assert!(c.contains("u_cstr_eq("));
        assert!(c.contains("u_string_eq("));
        assert!(c.contains("(~("));
        assert!(c.contains("__u_blk_"));
    }

    #[test]
    fn test_wasm_codegen_first_class_functions_and_closures() {
        let c = compile_wasm_c(
            r#"
            fn double(x: i32) -> i32 {
                return x * 2;
            }

            fn make_linear(m: i32, b: i32) -> fn(i32) -> i32 {
                return |x: i32| m * x + b;
            }

            fn apply_i32(x: i32, f: fn(i32) -> i32) -> i32 {
                return f(x);
            }

            fn main() {
                let offset = 7;
                let add_off = |x: i32| x + offset;
                print(apply_i32(5, double));
                print(add_off(10));
                print(make_linear(3, 5)(10));
                var fns = vec_new<fn(i32) -> i32>();
                fns.push(double);
                fns.push(add_off);
                for f in fns {
                    print(f(4));
                }
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert_eq!(c.matches("memcpy(").count(), c.matches("u_memcpy(").count());
        assert!(c.contains("u_memcpy("));
        assert!(c.contains("u_tramp_double"));
        assert!(c.contains("u_closure_"));
        assert!(c.contains("u_fn_fn1_i32__to__i32"));
    }

    #[test]
    fn test_wasm_codegen_format_strings_and_extended_str_builtins() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                let name = string_from("Wasm");
                let n = 41;
                let pi = 3.14;
                let ok = true;
                let msg = f"Hello {name}, score={n + 1}, pi={pi}, ok={ok}, {{lit}}, up={str_to_upper(&name)}";
                let low = str_to_lower(&name);
                let from = string_from("Wasm");
                let to = string_from("U-Lang");
                let rep = str_replace(&msg, &from, &to);
                let fs = float_to_string(2.5);
                let parsed = str_parse_f64(&fs);
                let parsed_ok = io_last_ok();
                print(&name);
                print(&msg);
                print(&low);
                print(&rep);
                print(parsed);
                print(parsed_ok);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(!c.contains("strtod("));
        assert!(c.contains("__u_fstr_"));
        assert!(c.contains("u_string_append_cstr("));
        assert!(c.contains("u_string_append_str("));
        assert!(c.contains("u_float_to_string("));
        assert!(c.contains("u_str_parse_f64("));
        assert!(c.contains("u_str_replace("));
        assert!(c.contains("u_str_to_upper("));
        assert!(c.contains("u_str_to_lower("));
    }

    fn compile_with_config(src: &str, config: FreestandingConfig) -> String {
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).unwrap();
        let plan = OwnershipChecker::new(&tinfo).check(&prog).unwrap();
        WasmCGenerator::with_config(&tinfo, &plan, config).generate(&prog)
    }

    #[test]
    fn test_bare_metal_config_emits_rv32_freestanding_c() {
        let c = compile_with_config(
            r#"
            fn main() {
                var acc = 0;
                var i = 0;
                while i < 5 {
                    acc = acc + i;
                    i = i + 1;
                }
                print(acc);
            }
            "#,
            FreestandingConfig::bare_metal(4096),
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("#define U_HEAP_SIZE 4096u"));
        assert!(c.contains("static uint8_t u_wasm_heap[U_HEAP_SIZE]"));
        assert!(c.contains("extern void u_host_log(const char *ptr, uint32_t len) __attribute__((weak));"));
        assert!(c.contains("if (u_host_log) u_host_log("));
        assert!(c.contains("ebreak"));
        assert!(c.contains("U_TRAP()"));
        assert!(c.contains("int32_t main(void)"));
        assert!(!c.contains("import_module(\"env\")"));
        assert!(!c.contains("export_name(\"u_main\")"));
        assert!(!c.contains("export_name(\"u_alloc\")"));
        assert!(!c.contains("9007199254740992.0"));
        assert!(!c.contains("exp_val > 308"));
        assert!(c.contains("u_print_f64(double v)"));
        assert!(c.contains("u_str_parse_f64(const u_string_t* s)"));
    }

    #[test]
    fn test_bare_metal_zero_heap_omits_static_heap_array() {
        let src = include_str!("../../../examples/riscv32-baremetal/hello_rv32.ul");
        let c = compile_with_config(src, FreestandingConfig::bare_metal(0));
        assert_freestanding_no_libc(&c);
        assert!(c.contains("#define U_HEAP_SIZE 0u"));
        assert!(!c.contains("static uint8_t u_wasm_heap"));
        assert!(!c.contains("u_blk_t"));
        assert!(c.contains("void* u_alloc(size_t n)"));
        assert!(c.contains("return NULL;"));
        assert!(c.contains("int32_t main(void)"));
        assert!(!c.contains("import_module(\"env\")"));
        assert!(!c.contains("export_name(\"u_main\")"));
    }

    #[test]
    fn test_bare_metal_closure_env_bytes_and_compact_types() {
        let c = compile_with_config(
            r#"
            fn apply(f: fn(u8) -> u8, x: u8) -> u8 {
                return f(x);
            }

            fn take_compact(a: i8, b: i16, c_val: u8, d: u16, e: u32, n: usize, x: f32) {
                let inc = |v: u8| v;
                let r = apply(inc, c_val);
                let s = f"{a} {b} {r} {d} {e} {n} {x}";
                print(a);
                print(b);
                print(r);
                print(d);
                print(e);
                print(n);
                print(x);
                print(&s);
            }

            fn main() {
                take_compact(-4 as i8, 300 as i16, 7 as u8, 500 as u16, 100000 as u32, 16 as usize, 1.5 as f32);
            }
            "#,
            FreestandingConfig::bare_metal(0),
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("#define U_CLOSURE_ENV_BYTES 16u"));
        assert!(c.contains("uint64_t env[(U_CLOSURE_ENV_BYTES + 7u) / 8u];"));
        assert!(c.contains("int8_t"));
        assert!(c.contains("int16_t"));
        assert!(c.contains("uint8_t"));
        assert!(c.contains("uint16_t"));
        assert!(c.contains("uint32_t"));
        assert!(c.contains("size_t"));
        assert!(c.contains("float"));
        assert!(c.contains("u_print_i64("));
        assert!(c.contains("u_print_u64("));
        assert!(c.contains("u_print_f64("));
        assert!(c.contains("u_uint_to_string("));
        assert!(c.contains("u_int_to_string("));
        assert!(c.contains("u_float_to_string("));
    }

    #[test]
    fn test_wasm32_default_closure_env_bytes() {
        let c = compile_with_config(
            r#"
            fn main() {
                let f = |x: i32| x + 1;
                print(f(41));
            }
            "#,
            FreestandingConfig::wasm32(),
        );
        assert!(c.contains("#define U_CLOSURE_ENV_BYTES 64u"));
        assert!(c.contains("uint64_t env[(U_CLOSURE_ENV_BYTES + 7u) / 8u];"));
    }

    #[test]
    fn test_zero_closure_env_bytes_clamps_array_length() {
        let mut cfg = FreestandingConfig::bare_metal(0);
        cfg.closure_env_bytes = 0;
        let c = compile_with_config(
            r#"
            fn main() {
                let f = |x: i32| x + 1;
                print(f(41));
            }
            "#,
            cfg,
        );
        assert!(c.contains("#define U_CLOSURE_ENV_BYTES 0u"));
        assert!(c.contains("uint64_t env[1u];"));
    }

    #[test]
    fn test_wasm_actor_timeouts_return_false_instead_of_stub_true() {
        let c = compile_wasm_c(
            r#"
            actor Worker {
                var count: i32 = 0;
                fn ping(&self) -> i32 {
                    return self.count;
                }
            }

            fn main() {
                let w = spawn Worker;
                let s = actor_send_timeout(w, 100);
                let r = actor_call_timeout(w, 100);
                print(s);
                print(r);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(!c.contains("actor != NULL && timeout_ms >= 0"));
        let send_pos = c
            .find("u_actor_send_timeout_ms(void* actor, int64_t timeout_ms)")
            .expect("missing u_actor_send_timeout_ms");
        let send_end = send_pos + c[send_pos..].find('}').expect("unclosed send fn");
        let send_body = &c[send_pos..send_end];
        assert!(send_body.contains("(void)actor;"));
        assert!(send_body.contains("(void)timeout_ms;"));
        assert!(send_body.contains("return false;"));

        let call_pos = c
            .find("u_actor_call_timeout_ms(void* actor, int64_t timeout_ms)")
            .expect("missing u_actor_call_timeout_ms");
        let call_end = call_pos + c[call_pos..].find('}').expect("unclosed call fn");
        let call_body = &c[call_pos..call_end];
        assert!(call_body.contains("(void)actor;"));
        assert!(call_body.contains("(void)timeout_ms;"));
        assert!(call_body.contains("return false;"));
    }

    #[test]
    fn test_wasm_await_emits_error_and_trap_for_value_and_void_futures() {
        let c = compile_wasm_c(
            r#"
            async fn compute(x: i32) -> i32 {
                return x + 1;
            }

            async fn label() -> String {
                return string_from("hi");
            }

            async fn noop() {
            }

            fn main() {
                let v = await compute(41);
                let s = await label();
                await noop();
                print(v);
                print(&s);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        let main_pos = c.find("int32_t u_main(void) {").expect("missing u_main");
        let main_body = &c[main_pos..];
        let err_count = main_body
            .matches("#error \"async/await is not supported on freestanding targets (wasm32-freestanding / bare-metal)\"")
            .count();
        assert_eq!(err_count, 3);
        let trap_count = main_body
            .matches("u_wasm_trap(\"async/await is not supported on freestanding targets\");")
            .count();
        assert_eq!(trap_count, 3);
        assert!(main_body.contains("int32_t __u_await_unsupported_1;"));
        assert!(main_body.contains("u_memset(&__u_await_unsupported_1, 0, sizeof(__u_await_unsupported_1));"));
        assert!(main_body.contains("u_string_t __u_await_unsupported_2;"));
        assert!(main_body.contains("u_memset(&__u_await_unsupported_2, 0, sizeof(__u_await_unsupported_2));"));
        assert!(main_body.contains("((void)0);"));
        assert!(!main_body.contains("u_fn_compute("));
        assert!(!main_body.contains("u_fn_label("));
        assert!(!main_body.contains("u_fn_noop("));
    }

    #[test]
    fn test_wasm_export_and_no_mangle_abi() {
        let c = compile_wasm_c(
            r#"
            fn helper(x: i32) -> i32 {
                return x + 1;
            }

            #[export]
            pub fn add(a: i32, b: i32) -> i32 {
                return helper(a) + b;
            }

            #[export("custom_mul")]
            pub fn mul(a: i32, b: i32) -> i32 {
                return a * b;
            }

            #[no_mangle]
            pub fn ping() -> i32 {
                return 42;
            }

            fn apply(f: fn(i32, i32) -> i32, x: i32, y: i32) -> i32 {
                return f(x, y);
            }

            fn main() {
                let s = add(1, 2);
                let p = mul(3, 4);
                let q = apply(mul, 5, 6);
                let r = ping();
                print(s + p + q + r);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("__attribute__((export_name(\"add\"))) int32_t add(int32_t a, int32_t b);"));
        assert!(c.contains("__attribute__((export_name(\"add\"))) int32_t add(int32_t a, int32_t b) {"));
        assert!(!c.contains("static inline int32_t add("));
        assert!(!c.contains("u_fn_add"));

        assert!(c.contains("__attribute__((export_name(\"custom_mul\"))) int32_t custom_mul(int32_t a, int32_t b);"));
        assert!(c.contains("__attribute__((export_name(\"custom_mul\"))) int32_t custom_mul(int32_t a, int32_t b) {"));
        assert!(!c.contains("static inline int32_t custom_mul("));
        assert!(!c.contains("u_fn_mul"));

        assert!(c.contains("__attribute__((export_name(\"ping\"))) int32_t ping(void);"));
        assert!(c.contains("__attribute__((export_name(\"ping\"))) int32_t ping(void) {"));
        assert!(!c.contains("static inline int32_t ping("));
        assert!(!c.contains("u_fn_ping"));

        assert!(c.contains("U_UNUSED static inline int32_t u_fn_helper(int32_t x)"));
        assert!(c.contains("return custom_mul(__a0, __a1);"));
        assert!(c.contains("__attribute__((export_name(\"u_main\"))) int32_t u_main(void) {"));

        let main_pos = c.find("int32_t u_main(void) {").expect("missing u_main");
        let main_body = &c[main_pos..];
        assert!(main_body.contains("add(1, 2)"));
        assert!(main_body.contains("custom_mul(3, 4)"));
        assert!(main_body.contains("ping()"));
    }

    #[test]
    fn test_bare_metal_export_and_no_mangle_omit_export_name() {
        let c = compile_with_config(
            r#"
            #[export]
            pub fn add(a: i32, b: i32) -> i32 {
                return a + b;
            }

            #[export("custom_mul")]
            pub fn mul(a: i32, b: i32) -> i32 {
                return a * b;
            }

            #[no_mangle]
            pub fn ping() -> i32 {
                return 7;
            }

            fn main() {
                print(add(1, 2) + mul(3, 4) + ping());
            }
            "#,
            FreestandingConfig::bare_metal(0),
        );
        assert_freestanding_no_libc(&c);
        assert!(!c.contains("export_name("));
        assert!(c.contains("int32_t add(int32_t a, int32_t b);"));
        assert!(c.contains("int32_t add(int32_t a, int32_t b) {"));
        assert!(!c.contains("static inline int32_t add("));
        assert!(c.contains("int32_t custom_mul(int32_t a, int32_t b);"));
        assert!(c.contains("int32_t custom_mul(int32_t a, int32_t b) {"));
        assert!(!c.contains("static inline int32_t custom_mul("));
        assert!(c.contains("int32_t ping(void);"));
        assert!(c.contains("int32_t ping(void) {"));
        assert!(!c.contains("static inline int32_t ping("));
        assert!(c.contains("int32_t main(void) {"));
        let main_pos = c.find("int32_t main(void) {").expect("missing main");
        let main_body = &c[main_pos..];
        assert!(main_body.contains("add(1, 2)"));
        assert!(main_body.contains("custom_mul(3, 4)"));
        assert!(main_body.contains("ping()"));
    }

    #[test]
    fn test_wasm_repr_c_markers() {
        let c = compile_wasm_c(
            r#"
            #[repr(C)]
            struct PacketHeader {
                magic: u32,
                version: u16,
                flags: u16,
            }

            #[repr(C)]
            enum Status {
                Ok,
                Err(i32),
            }

            struct Regular {
                x: i32,
            }

            fn main() {
                let h = PacketHeader { magic: 1 as u32, version: 2 as u16, flags: 3 as u16 };
                let s = Status::Err(5);
                let r = Regular { x: 9 };
                print(h.magic);
                match s {
                    Status::Ok => { print(0); }
                    Status::Err(code) => { print(code); }
                }
                print(r.x);
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("/* #[repr(C)] */\nstruct u_type_PacketHeader {"));
        assert!(c.contains("/* #[repr(C)] */\nstruct u_type_Status {"));
        assert!(!c.contains("/* #[repr(C)] */\nstruct u_type_Regular {"));

        let hdr_pos = c.find("struct u_type_PacketHeader {").expect("missing PacketHeader");
        let hdr_end = hdr_pos + c[hdr_pos..].find('}').expect("unclosed PacketHeader");
        let hdr_body = &c[hdr_pos..hdr_end];
        let p_magic = hdr_body.find("uint32_t magic;").expect("missing magic");
        let p_version = hdr_body.find("uint16_t version;").expect("missing version");
        let p_flags = hdr_body.find("uint16_t flags;").expect("missing flags");
        assert!(p_magic < p_version && p_version < p_flags);
    }

    #[test]
    fn test_wasm_codegen_u64_and_char_basics() {
        let c = compile_wasm_c(
            r#"
            fn main() {
                let z: u64 = 0;
                let big: u64 = 9999999;
                let ch: char = 'a';
                let heart: char = '\u{2764}';
                let msg = f"z={z} big={big} ch={ch} heart={heart}";
                print(z);
                print(&big);
                print(ch);
                print(&heart);
                print(&msg);

                let tag = match ch {
                    'a' => 1,
                    '\u{2764}' => 2,
                    _ => 0,
                };
                print(tag);

                let u_tag = match z {
                    0 => 10,
                    _ => 20,
                };
                print(u_tag);

                var m = hashmap_new<u64, char>();
                m.insert(big, ch);
                let ok = m.contains_key(&big);
                let got = m.get_or(&big, 'x');
                print(ok);
                print(got);

                var cm = hashmap_new<char, u64>();
                cm.insert(heart, big);
                print(cm.get_or(&heart, 0));
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("uint64_t z = 0ULL;"));
        assert!(c.contains("uint64_t big = 9999999ULL;"));
        assert!(c.contains("uint32_t ch = ((uint32_t)97u);"));
        assert!(c.contains("uint32_t heart = ((uint32_t)10084u);"));
        assert!(c.contains("u_char_to_utf8("));
        assert!(c.contains("u_char_to_string("));
        assert!(c.contains("u_print_char(ch)"));
        assert!(c.contains("u_print_char(*((&(heart))))"));
        assert!(c.contains("u_print_u64((uint64_t)(z))"));
        assert!(c.contains("u_uint_to_string((uint64_t)(z))"));
        assert!(c.contains("u_char_to_string(ch)"));
        assert!(c.contains("((uint32_t)97u)"));
        assert!(c.contains("((uint32_t)10084u)"));
        assert!(c.contains("== 0ULL"));
        assert!(c.contains("u_hm_u64_char"));
        assert!(c.contains("u_hash_u64"));
        assert!(c.contains("u_eq_u64"));
        assert!(c.contains("u_hm_char_u64"));
        assert!(c.contains("u_hash_char"));
        assert!(c.contains("u_eq_char"));
    }

    #[test]
    fn test_wasm_codegen_match_guards_stmt_and_expr() {
        let c = compile_wasm_c(
            r#"
            enum Msg {
                Text(String),
                Num(i32),
            }

            fn classify_enum_stmt(m: Msg, flag: bool) -> i32 {
                match m {
                    Msg::Text(s) if string_len(&s) > 3 => {
                        return 1;
                    }
                    Msg::Text(s) => {
                        return 2;
                    }
                    Msg::Num(n) if n > 10 && flag => {
                        return 3;
                    }
                    Msg::Num(n) => {
                        return n;
                    }
                }
            }

            fn classify_enum_expr(m: Msg, flag: bool) -> i32 {
                return match m {
                    Msg::Text(s) if string_len(&s) > 5 => 10,
                    Msg::Text(s) => string_len(&s) as i32,
                    Msg::Num(n) if n < 0 => -1,
                    _ if flag => 99,
                    _ => 0,
                };
            }

            fn classify_lit_and_tuple(c: char, n: u64, flag: bool) -> i32 {
                var out = 0;
                match c {
                    'a' if flag => { out = 1; }
                    'a' => { out = 2; }
                    _ => { out = 3; }
                }
                let t = (c, n);
                let tv = match t {
                    ('a', x) if x > 5 => 100,
                    ('a', _) => 200,
                    _ => 300,
                };
                match string_from("hello") {
                    "hello" if flag => { out = out + 10; }
                    _ => { out = out + 20; }
                }
                let lv = match n {
                    0 if flag => 7,
                    0 => 8,
                    _ => 9,
                };
                return out + tv + lv;
            }

            fn unguarded_enum(m: Msg) -> i32 {
                match m {
                    Msg::Text(_) => { return 1; }
                    Msg::Num(n) => { return n; }
                }
            }

            fn main() {
                print(classify_enum_stmt(Msg::Text(string_from("hello")), true));
                print(classify_enum_expr(Msg::Num(5), true));
                print(classify_lit_and_tuple('a', 0, false));
                print(unguarded_enum(Msg::Num(42)));
            }
            "#,
        );
        assert_freestanding_no_libc(&c);
        assert!(c.contains("__u_matched_"));

        let fn_body = |name: &str| -> &str {
            let prefix = format!("u_fn_{}(", name);
            let (start, _) = c
                .match_indices(&prefix)
                .find(|(idx, _)| {
                    let after = &c[*idx..];
                    after
                        .find('\n')
                        .map(|nl| after[..nl].ends_with(") {"))
                        .unwrap_or(false)
                })
                .unwrap_or_else(|| panic!("missing definition for {name}"));
            let end = c[start..]
                .find("\n}\n")
                .map(|i| start + i + 2)
                .unwrap_or(c.len());
            &c[start..end]
        };

        let s_body = fn_body("classify_enum_stmt");
        assert!(s_body.contains("bool __u_matched_"));
        assert!(s_body.contains(".tag == 0"));
        assert!(s_body.contains(".tag == 1"));
        assert!(!s_body.contains("switch ("));

        let e_body = fn_body("classify_enum_expr");
        assert!(e_body.contains("bool __u_matched_"));
        assert!(e_body.contains("u_wasm_trap(\"u runtime panic: unmatched enum variant\")"));
        assert!(!e_body.contains("switch ("));

        let lt_body = fn_body("classify_lit_and_tuple");
        assert!(lt_body.contains("((uint32_t)97u)"));
        assert!(lt_body.contains("== 0ULL"));
        assert!(lt_body.contains("u_string_drop(&__u_match_"));

        let u_body = fn_body("unguarded_enum");
        assert!(u_body.contains("switch ("));
        assert!(!u_body.contains("__u_matched_"));
    }

    #[test]
    fn test_partial_move_tuple_and_scoped_var_names() {
        let c = compile_wasm_c(
            r#"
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
            "#,
        );
        assert_freestanding_no_libc(&c);

        // Tuple partial-move drop must use C tuple member `.f1`, never `.1` or `._1`.
        assert!(
            c.contains("&res.f1"),
            "expected tuple partial-move drop on &res.f1:\n{}",
            c
        );
        assert!(!c.contains("&res.1"));
        assert!(!c.contains("&res._1"));

        let fn_body = |name: &str| -> &str {
            let prefix = format!("u_fn_{}(", name);
            let (start, _) = c
                .match_indices(&prefix)
                .find(|(idx, _)| {
                    let after = &c[*idx..];
                    after
                        .find('\n')
                        .map(|nl| after[..nl].ends_with(") {"))
                        .unwrap_or(false)
                })
                .unwrap_or_else(|| panic!("missing definition for {name}"));
            let end = c[start..]
                .find("\n}\n")
                .map(|i| start + i + 2)
                .unwrap_or(c.len());
            &c[start..end]
        };

        // `unrelated_res_user` must not inherit `__drop_res_1` or `__drop_res_tok` from other fns.
        let unrelated_fn = fn_body("unrelated_res_user");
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
    }
}
