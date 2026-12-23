//! Zero-dependency incremental build cache for `ul build`.
//!
//! Uses a deterministic dual-lane 64-bit FNV-1a hasher with splitmix64 finalization
//! (128-bit hex key) to cache generated C99 sources and compiled binaries under
//! `<project_dir_or_cwd>/target/u-cache/` (falling back to the OS temp directory).

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const FNV_OFFSET_1: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_OFFSET_2: u64 = 0xaf63_dc4c_8601_ec8c;
const FNV_PRIME_1: u64 = 0x0000_0100_0000_01b3;
const FNV_PRIME_2: u64 = 0x0000_0100_0000_01d5;

/// Deterministic 128-bit hasher built from two FNV-1a lanes + splitmix64 mixing.
#[derive(Debug, Clone)]
struct Hasher128 {
    lane1: u64,
    lane2: u64,
}

impl Hasher128 {
    fn new() -> Self {
        Self {
            lane1: FNV_OFFSET_1,
            lane2: FNV_OFFSET_2,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.lane1 ^= u64::from(b);
            self.lane1 = self.lane1.wrapping_mul(FNV_PRIME_1);
            self.lane2 ^= u64::from(b);
            self.lane2 = self.lane2.wrapping_mul(FNV_PRIME_2);
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    fn write_bool(&mut self, v: bool) {
        self.write_u8(u8::from(v));
    }

    fn write_len_prefixed(&mut self, bytes: &[u8]) {
        self.write_bytes(&(bytes.len() as u64).to_le_bytes());
        self.write_bytes(bytes);
    }

    fn write_str(&mut self, s: &str) {
        self.write_len_prefixed(s.as_bytes());
    }

    fn write_opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(val) => {
                self.write_u8(1);
                self.write_str(val);
            }
            None => self.write_u8(0),
        }
    }

    fn write_opt_usize(&mut self, v: Option<usize>) {
        match v {
            Some(val) => {
                self.write_u8(1);
                self.write_bytes(&(val as u64).to_le_bytes());
            }
            None => self.write_u8(0),
        }
    }

    fn finish_hex(&self) -> String {
        let h1 = splitmix64(self.lane1 ^ self.lane2.rotate_left(17));
        let h2 = splitmix64(self.lane2 ^ self.lane1.rotate_right(23) ^ 0x9e37_79b9_7f4a_7c15);
        format!("{:016x}{:016x}", h1, h2)
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn hash_bytes_64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET_1;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME_1);
    }
    splitmix64(h)
}

static COMPILER_BINARY_FINGERPRINT: OnceLock<String> = OnceLock::new();

/// Return a deterministic hex fingerprint of the running compiler binary, cached per process.
///
/// Hashes the contents of `std::env::current_exe()` so rebuilding `ul` at the same package
/// version (including same-second or same-size rebuilds) invalidates stale cache entries.
/// If the executable cannot be read, falls back to `CARGO_PKG_VERSION` plus available
/// file metadata (`len` and modification time).
pub fn compiler_binary_fingerprint() -> &'static str {
    COMPILER_BINARY_FINGERPRINT
        .get_or_init(compute_compiler_binary_fingerprint)
        .as_str()
}

fn compute_compiler_binary_fingerprint() -> String {
    let mut h = Hasher128::new();
    match std::env::current_exe() {
        Ok(exe_path) => {
            if hash_file_into(&exe_path, &mut h) {
                return h.finish_hex();
            }
            h = Hasher128::new();
            h.write_str("exe-meta-v1");
            h.write_str(env!("CARGO_PKG_VERSION"));
            if let Ok(meta) = std::fs::metadata(&exe_path) {
                h.write_u8(1);
                h.write_bytes(&meta.len().to_le_bytes());
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
                        h.write_u8(1);
                        h.write_bytes(&dur.as_secs().to_le_bytes());
                        h.write_bytes(&dur.subsec_nanos().to_le_bytes());
                    } else {
                        h.write_u8(0);
                    }
                } else {
                    h.write_u8(0);
                }
            } else {
                h.write_u8(0);
            }
            h.finish_hex()
        }
        Err(_) => {
            h.write_str("exe-ver-v1");
            h.write_str(env!("CARGO_PKG_VERSION"));
            h.finish_hex()
        }
    }
}

fn hash_file_into(path: &Path, hasher: &mut Hasher128) -> bool {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    hasher.write_str("exe-content-v1");
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => hasher.write_bytes(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
}

/// Inputs that uniquely determine the build output for a single compilation unit.
pub struct BuildCacheInput<'a> {
    pub root_file: &'a Path,
    pub source: &'a str,
    pub manifest_dir: Option<&'a Path>,
    pub target: Option<&'a str>,
    pub cpu: Option<&'a str>,
    pub target_os: &'a str,
    pub is_wasm_target: bool,
    pub is_windows_target: bool,
    pub opt_level: u8,
    pub optimize: bool,
    pub debug_info: bool,
    pub check_leaks: bool,
    pub no_alloc: bool,
    pub heap_bytes: Option<usize>,
    pub closure_env_bytes: Option<usize>,
    pub enabled_features: &'a HashSet<String>,
    pub package_roots: Option<&'a HashMap<String, PathBuf>>,
}

/// A computed cache key bound to a cache directory and target artifact extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCacheKey {
    key: String,
    cache_dir: PathBuf,
    bin_ext: &'static str,
    deps: Vec<(PathBuf, u64)>,
}

/// Return the default incremental cache directory for the given project directory.
pub fn default_cache_dir(project_dir: Option<&Path>) -> PathBuf {
    let base = project_dir
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    match base {
        Some(dir) => dir.join("target").join("u-cache"),
        None => std::env::temp_dir().join("u-build-cache"),
    }
}

impl BuildCacheKey {
    /// Compute a cache key storing artifacts in the default cache directory.
    pub fn compute(input: &BuildCacheInput<'_>) -> Self {
        let project_dir = input.manifest_dir.or_else(|| input.root_file.parent());
        Self::compute_in_dir(input, default_cache_dir(project_dir))
    }

    /// Compute a cache key storing artifacts in an explicit `cache_dir`.
    pub fn compute_in_dir(input: &BuildCacheInput<'_>, cache_dir: PathBuf) -> Self {
        Self::compute_in_dir_with_fingerprint(input, cache_dir, compiler_binary_fingerprint())
    }

    /// Compute a cache key using an explicit compiler fingerprint.
    fn compute_in_dir_with_fingerprint(
        input: &BuildCacheInput<'_>,
        cache_dir: PathBuf,
        compiler_fingerprint: &str,
    ) -> Self {
        let mut h = Hasher128::new();

        // Compiler version & binary fingerprint
        h.write_str("u-build-cache-v3");
        h.write_str(env!("CARGO_PKG_VERSION"));
        h.write_str(compiler_fingerprint);

        // Target & compilation flags
        h.write_opt_str(input.target);
        h.write_opt_str(input.cpu);
        h.write_str(input.target_os);
        h.write_bool(input.is_wasm_target);
        h.write_bool(input.is_windows_target);
        h.write_u8(input.opt_level);
        h.write_bool(input.optimize);
        h.write_bool(input.debug_info);
        h.write_bool(input.check_leaks);
        h.write_bool(input.no_alloc);
        h.write_opt_usize(input.heap_bytes);
        h.write_opt_usize(input.closure_env_bytes);

        // Sorted enabled features
        let mut features: Vec<&str> = input.enabled_features.iter().map(String::as_str).collect();
        features.sort_unstable();
        h.write_bytes(&(features.len() as u64).to_le_bytes());
        for feat in features {
            h.write_str(feat);
        }

        // Optional manifest & lockfile
        if let Some(dir) = input.manifest_dir {
            for name in ["ul.toml", "ul.lock"] {
                let p = dir.join(name);
                if let Ok(bytes) = std::fs::read(&p) {
                    h.write_u8(1);
                    h.write_str(&p.to_string_lossy());
                    h.write_len_prefixed(&bytes);
                } else {
                    h.write_u8(0);
                }
            }
        } else {
            h.write_u8(0);
            h.write_u8(0);
        }

        // Root source file contents
        h.write_str(&input.root_file.to_string_lossy());
        h.write_str(input.source);

        // Transitive imported module files (sorted for deterministic hashing)
        let deps = collect_imported_deps(
            input.root_file,
            input.source,
            input.manifest_dir,
            input.package_roots,
        );
        h.write_bytes(&(deps.len() as u64).to_le_bytes());
        for (dep_path, dep_hash) in &deps {
            h.write_str(&dep_path.to_string_lossy());
            h.write_bytes(&dep_hash.to_le_bytes());
        }

        let bin_ext = if input.is_wasm_target {
            ".wasm"
        } else if input.is_windows_target {
            ".exe"
        } else {
            ".bin"
        };

        Self {
            key: h.finish_hex(),
            cache_dir,
            bin_ext,
            deps,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(&self) -> &str {
        &self.key
    }

    pub fn c_path(&self) -> PathBuf {
        self.cache_dir.join(format!("{}.c", self.key))
    }

    pub fn bin_path(&self) -> PathBuf {
        self.cache_dir.join(format!("{}{}", self.key, self.bin_ext))
    }

    pub fn deps_path(&self) -> PathBuf {
        self.cache_dir.join(format!("{}.deps", self.key))
    }

    /// Return cached generated C99 code if present and readable.
    pub fn lookup_cached_c(&self) -> Option<String> {
        let path = self.c_path();
        std::fs::read_to_string(path).ok()
    }

    /// Return the path to the cached compiled binary if present.
    pub fn lookup_cached_bin(&self) -> Option<PathBuf> {
        let path = self.bin_path();
        if path.is_file() {
            Some(path)
        } else {
            None
        }
    }

    /// Store generated C99 code in the cache, ignoring any IO error.
    pub fn store_c(&self, c_code: &str) {
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let _ = std::fs::write(self.c_path(), c_code);
        self.store_deps();
    }

    /// Store a compiled binary in the cache, ignoring any IO error.
    pub fn store_bin(&self, bin_path: &Path) {
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let _ = std::fs::copy(bin_path, self.bin_path());
        self.store_deps();
    }

    /// Store the discovered dependency manifest (`<hash>\t<path>` lines), ignoring IO errors.
    fn store_deps(&self) {
        if self.deps.is_empty() {
            return;
        }
        let mut content = String::new();
        for (path, hash) in &self.deps {
            content.push_str(&format!("{:016x}\t{}\n", hash, path.display()));
        }
        let _ = std::fs::write(self.deps_path(), content);
    }
}

/// Walk `import ...;` declarations starting from the root source file and return
/// a sorted list of `(canonical_path, content_hash)` pairs for all reachable local files.
fn collect_imported_deps(
    root_file: &Path,
    root_source: &str,
    manifest_dir: Option<&Path>,
    package_roots: Option<&HashMap<String, PathBuf>>,
) -> Vec<(PathBuf, u64)> {
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: VecDeque<(PathBuf, String)> = VecDeque::new();
    let mut deps: HashMap<PathBuf, u64> = HashMap::new();

    let canon_root = std::fs::canonicalize(root_file).unwrap_or_else(|_| root_file.to_path_buf());
    visited.insert(canon_root.clone());
    queue.push_back((canon_root, root_source.to_string()));

    while let Some((cur_file, cur_source)) = queue.pop_front() {
        let cur_dir = cur_file.parent().unwrap_or_else(|| Path::new("."));
        for spec in parse_import_specs(&cur_source) {
            if let Some(resolved) = resolve_import_path(&spec, cur_dir, manifest_dir, package_roots)
            {
                let canon = std::fs::canonicalize(&resolved).unwrap_or(resolved);
                if visited.contains(&canon) {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(&canon) {
                    let hash = hash_bytes_64(&bytes);
                    visited.insert(canon.clone());
                    deps.insert(canon.clone(), hash);
                    if let Ok(text) = String::from_utf8(bytes) {
                        queue.push_back((canon, text));
                    }
                }
            }
        }
    }

    let mut out: Vec<(PathBuf, u64)> = deps.into_iter().collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Extract raw import targets from lines like `import foo.bar;`, `import "foo.ul";`,
/// or `pub import foo;`.
fn parse_import_specs(source: &str) -> Vec<String> {
    let mut specs = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let rest = if let Some(r) = trimmed.strip_prefix("import ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("pub import ") {
            r
        } else {
            continue;
        };

        // Drop inline comments and trailing semicolon / alias
        let no_comment = rest.split("//").next().unwrap_or(rest).trim();
        let stmt = no_comment.split(';').next().unwrap_or(no_comment).trim();
        if stmt.is_empty() {
            continue;
        }
        let target = if let Some(stripped) = stmt.strip_prefix('"') {
            stripped.split('"').next().unwrap_or("").trim()
        } else {
            stmt.split_whitespace().next().unwrap_or("").trim()
        };
        if !target.is_empty() {
            specs.push(target.to_string());
        }
    }
    specs
}

fn resolve_import_path(
    spec: &str,
    cur_dir: &Path,
    manifest_dir: Option<&Path>,
    package_roots: Option<&HashMap<String, PathBuf>>,
) -> Option<PathBuf> {
    // Explicit path with .ul extension or path separator
    if spec.ends_with(".ul") || spec.contains('/') || spec.contains('\\') {
        let direct = cur_dir.join(spec);
        if direct.is_file() {
            return Some(direct);
        }
        let with_ext = cur_dir.join(format!("{}.ul", spec));
        if with_ext.is_file() {
            return Some(with_ext);
        }
        if let Some(dir) = manifest_dir {
            let p = dir.join(spec);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // Dotted or `::`-separated module path (e.g. `math.vec` or `pkg::sub`)
    let rel_parts: Vec<&str> = spec
        .split(['.', ':'])
        .filter(|s| !s.is_empty())
        .collect();
    if rel_parts.is_empty() {
        return None;
    }

    let mut search_bases: Vec<PathBuf> = vec![cur_dir.to_path_buf()];
    if let Some(dir) = manifest_dir {
        search_bases.push(dir.to_path_buf());
        search_bases.push(dir.join("src"));
    }

    let rel_path: PathBuf = rel_parts.iter().collect();
    for base in search_bases {
        let file_cand = base.join(&rel_path).with_extension("ul");
        if file_cand.is_file() {
            return Some(file_cand);
        }
        let mod_cand = base.join(&rel_path).join("mod.ul");
        if mod_cand.is_file() {
            return Some(mod_cand);
        }
    }

    // Check package roots for `<pkg>` or `<pkg>.<submod>`
    if let Some(roots) = package_roots {
        if let Some(root_dir) = roots.get(rel_parts[0]) {
            if rel_parts.len() == 1 {
                for entry in ["lib.ul", "main.ul", "mod.ul"] {
                    let cand = root_dir.join(entry);
                    if cand.is_file() {
                        return Some(cand);
                    }
                    let src_cand = root_dir.join("src").join(entry);
                    if src_cand.is_file() {
                        return Some(src_cand);
                    }
                }
            } else {
                let sub: PathBuf = rel_parts[1..].iter().collect();
                for base in [root_dir.to_path_buf(), root_dir.join("src")] {
                    let cand = base.join(&sub).with_extension("ul");
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "u_build_cache_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn deterministic_hash_key() {
        let dir = make_temp_dir("det");
        let root = dir.join("main.ul");
        let features = HashSet::from(["b".to_string(), "a".to_string()]);
        let features_rev = HashSet::from(["a".to_string(), "b".to_string()]);

        let input1 = BuildCacheInput {
            root_file: &root,
            source: "fn main() -> i32 { return 0; }",
            manifest_dir: None,
            target: None,
            cpu: None,
            target_os: "linux",
            is_wasm_target: false,
            is_windows_target: false,
            opt_level: 2,
            optimize: true,
            debug_info: false,
            check_leaks: false,
            no_alloc: false,
            heap_bytes: None,
            closure_env_bytes: None,
            enabled_features: &features,
            package_roots: None,
        };
        let input2 = BuildCacheInput {
            enabled_features: &features_rev,
            ..input1
        };

        let k1 = BuildCacheKey::compute_in_dir(&input1, dir.join("cache"));
        let k2 = BuildCacheKey::compute_in_dir(&input2, dir.join("cache"));
        assert_eq!(k1.as_str(), k2.as_str());
        assert_eq!(k1.as_str().len(), 32);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_changes_on_inputs() {
        let dir = make_temp_dir("diff");
        let root = dir.join("main.ul");
        let empty = HashSet::new();
        let with_feat = HashSet::from(["net".to_string()]);
        let cache_dir = dir.join("cache");

        let base = BuildCacheInput {
            root_file: &root,
            source: "fn main() -> i32 { return 0; }",
            manifest_dir: None,
            target: Some("x86_64-unknown-linux-gnu"),
            cpu: None,
            target_os: "linux",
            is_wasm_target: false,
            is_windows_target: false,
            opt_level: 2,
            optimize: true,
            debug_info: false,
            check_leaks: false,
            no_alloc: false,
            heap_bytes: None,
            closure_env_bytes: None,
            enabled_features: &empty,
            package_roots: None,
        };
        let base_key = BuildCacheKey::compute_in_dir(&base, cache_dir.clone());

        let diff_src = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                source: "fn main() -> i32 { return 1; }",
                ..base
            },
            cache_dir.clone(),
        );
        let diff_target = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                target: Some("wasm32-unknown-unknown"),
                is_wasm_target: true,
                ..base
            },
            cache_dir.clone(),
        );
        let diff_opt = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                opt_level: 3,
                ..base
            },
            cache_dir.clone(),
        );
        let diff_leaks = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                check_leaks: true,
                ..base
            },
            cache_dir.clone(),
        );
        let diff_feat = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                enabled_features: &with_feat,
                ..base
            },
            cache_dir.clone(),
        );
        let diff_cpu_empty = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                cpu: Some(""),
                ..base
            },
            cache_dir.clone(),
        );
        let diff_cpu_v3 = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                cpu: Some("x86-64-v3"),
                ..base
            },
            cache_dir.clone(),
        );
        let diff_cpu_v4 = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                cpu: Some("x86-64-v4"),
                ..base
            },
            cache_dir.clone(),
        );
        let diff_no_alloc = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                no_alloc: true,
                ..base
            },
            cache_dir.clone(),
        );
        let diff_heap = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                heap_bytes: Some(8192),
                ..base
            },
            cache_dir.clone(),
        );
        let diff_heap_zero = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                heap_bytes: Some(0),
                ..base
            },
            cache_dir.clone(),
        );
        let diff_closure_env = BuildCacheKey::compute_in_dir(
            &BuildCacheInput {
                closure_env_bytes: Some(16),
                ..base
            },
            cache_dir,
        );

        assert_ne!(base_key.as_str(), diff_src.as_str());
        assert_ne!(base_key.as_str(), diff_target.as_str());
        assert_ne!(base_key.as_str(), diff_opt.as_str());
        assert_ne!(base_key.as_str(), diff_leaks.as_str());
        assert_ne!(base_key.as_str(), diff_feat.as_str());
        assert_ne!(base_key.as_str(), diff_cpu_empty.as_str());
        assert_ne!(base_key.as_str(), diff_cpu_v3.as_str());
        assert_ne!(base_key.as_str(), diff_cpu_v4.as_str());
        assert_ne!(diff_cpu_empty.as_str(), diff_cpu_v3.as_str());
        assert_ne!(diff_cpu_empty.as_str(), diff_cpu_v4.as_str());
        assert_ne!(diff_cpu_v3.as_str(), diff_cpu_v4.as_str());
        assert_ne!(base_key.as_str(), diff_no_alloc.as_str());
        assert_ne!(base_key.as_str(), diff_heap.as_str());
        assert_ne!(base_key.as_str(), diff_heap_zero.as_str());
        assert_ne!(diff_heap.as_str(), diff_heap_zero.as_str());
        assert_ne!(base_key.as_str(), diff_closure_env.as_str());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip_store_and_lookup() {
        let dir = make_temp_dir("rt");
        let root = dir.join("main.ul");
        let dep = dir.join("helper.ul");
        std::fs::write(&dep, "fn helper() -> i32 { return 42; }").unwrap();
        let src = "import helper;\nfn main() -> i32 { return helper(); }";
        let features = HashSet::new();
        let cache_dir = dir.join("cache");

        let input = BuildCacheInput {
            root_file: &root,
            source: src,
            manifest_dir: None,
            target: None,
            cpu: None,
            target_os: "linux",
            is_wasm_target: false,
            is_windows_target: false,
            opt_level: 2,
            optimize: true,
            debug_info: false,
            check_leaks: false,
            no_alloc: false,
            heap_bytes: None,
            closure_env_bytes: None,
            enabled_features: &features,
            package_roots: None,
        };
        let key = BuildCacheKey::compute_in_dir(&input, cache_dir.clone());
        assert!(key.lookup_cached_c().is_none());
        assert!(key.lookup_cached_bin().is_none());

        let fake_c = "int main(void) { return 42; }\n";
        key.store_c(fake_c);
        assert_eq!(key.lookup_cached_c().as_deref(), Some(fake_c));
        assert!(key.deps_path().is_file());

        let fake_bin = dir.join("out.bin");
        std::fs::write(&fake_bin, b"\x7fELFfake").unwrap();
        key.store_bin(&fake_bin);
        let cached_bin = key.lookup_cached_bin().expect("cached bin should exist");
        assert_eq!(std::fs::read(cached_bin).unwrap(), b"\x7fELFfake");

        // Editing an imported dependency invalidates the key.
        std::fs::write(&dep, "fn helper() -> i32 { return 99; }").unwrap();
        let key_after = BuildCacheKey::compute_in_dir(&input, cache_dir);
        assert_ne!(key.as_str(), key_after.as_str());
        assert!(key_after.lookup_cached_bin().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiler_fingerprint_invalidates_cache_key() {
        let dir = make_temp_dir("fp_invalidate");
        let root = dir.join("main.ul");
        let features = HashSet::new();
        let cache_dir = dir.join("cache");

        let input = BuildCacheInput {
            root_file: &root,
            source: "fn main() {}",
            manifest_dir: None,
            target: None,
            cpu: None,
            target_os: "windows",
            is_wasm_target: false,
            is_windows_target: true,
            opt_level: 2,
            optimize: true,
            debug_info: false,
            check_leaks: false,
            no_alloc: false,
            heap_bytes: None,
            closure_env_bytes: None,
            enabled_features: &features,
            package_roots: None,
        };

        let k1 = BuildCacheKey::compute_in_dir_with_fingerprint(
            &input,
            cache_dir.clone(),
            "00000000000000000000000000000001",
        );
        let k2 = BuildCacheKey::compute_in_dir_with_fingerprint(
            &input,
            cache_dir,
            "00000000000000000000000000000002",
        );

        let fake_c = "int main(void) { return 0; }\n";
        k1.store_c(fake_c);
        assert_ne!(k1.as_str(), k2.as_str());
        assert_eq!(k1.lookup_cached_c().as_deref(), Some(fake_c));
        assert!(k2.lookup_cached_c().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiler_fingerprint_same_value_hits_cache() {
        let dir = make_temp_dir("fp_hit");
        let root = dir.join("main.ul");
        let features = HashSet::new();
        let cache_dir = dir.join("cache");

        let input = BuildCacheInput {
            root_file: &root,
            source: "fn main() {}",
            manifest_dir: None,
            target: None,
            cpu: None,
            target_os: "windows",
            is_wasm_target: false,
            is_windows_target: true,
            opt_level: 2,
            optimize: true,
            debug_info: false,
            check_leaks: false,
            no_alloc: false,
            heap_bytes: None,
            closure_env_bytes: None,
            enabled_features: &features,
            package_roots: None,
        };

        let fp = "deadbeefcafebabe0123456789abcdef";
        let k1 = BuildCacheKey::compute_in_dir_with_fingerprint(&input, cache_dir.clone(), fp);
        let k2 = BuildCacheKey::compute_in_dir_with_fingerprint(&input, cache_dir, fp);

        let fake_c = "int main(void) { return 0; }\n";
        k1.store_c(fake_c);
        assert_eq!(k1.as_str(), k2.as_str());
        assert_eq!(k2.lookup_cached_c().as_deref(), Some(fake_c));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiler_binary_fingerprint_is_stable_hex() {
        let fp1 = compiler_binary_fingerprint();
        let fp2 = compiler_binary_fingerprint();
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 32);
        assert!(fp1.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
