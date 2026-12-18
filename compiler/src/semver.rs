// semver.rs — Semantic Versioning 2.0.0 & Transitive Dependency Solver for U Language
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Pure-Rust (zero external dependencies) implementation of:
// - SemVer 2.0.0 Version parsing, formatting, and precedence ordering
// - Cargo/UL_TOML_SPEC-compatible VersionReq constraint matching
// - Deterministic backtracking DependencySolver with topological build ordering,
//   conflict reporting, missing-package detection, and cycle detection.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

// ============================================================================
// Version (SemVer 2.0.0)
// ============================================================================

/// A Semantic Version 2.0.0 value (`MAJOR.MINOR.PATCH[-PRERELEASE]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    /// Create a release version without a prerelease tag.
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Version {
            major,
            minor,
            patch,
            pre: None,
        }
    }

    /// Create a version with an explicit prerelease tag.
    pub fn with_pre(major: u64, minor: u64, patch: u64, pre: impl Into<String>) -> Self {
        Version {
            major,
            minor,
            patch,
            pre: Some(pre.into()),
        }
    }

    /// Parse a SemVer 2.0.0 string.
    pub fn parse(input: &str) -> Result<Self, String> {
        input.parse()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{}", pre)?;
        }
        Ok(())
    }
}

/// Parse a non-negative SemVer numeric identifier (no leading zeros unless `"0"`).
fn parse_numeric_ident(s: &str, label: &str) -> Result<u64, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid {} version component '{}'", label, s));
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(format!(
            "leading zero not allowed in {} version component '{}'",
            label, s
        ));
    }
    s.parse::<u64>()
        .map_err(|_| format!("{} version component '{}' overflows u64", label, s))
}

/// Validate a SemVer 2.0.0 prerelease string (`ident(.ident)*`).
fn validate_prerelease(pre: &str) -> Result<(), String> {
    if pre.is_empty() {
        return Err("empty prerelease identifier".to_string());
    }
    for ident in pre.split('.') {
        if ident.is_empty() {
            return Err(format!(
                "empty segment in prerelease identifier '{}'",
                pre
            ));
        }
        if !ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(format!(
                "invalid character in prerelease identifier '{}'",
                pre
            ));
        }
        let all_digits = ident.bytes().all(|b| b.is_ascii_digit());
        if all_digits && ident.len() > 1 && ident.starts_with('0') {
            return Err(format!(
                "leading zero not allowed in numeric prerelease identifier '{}'",
                ident
            ));
        }
    }
    Ok(())
}

/// Validate optional SemVer 2.0.0 build metadata (`ident(.ident)*`).
fn validate_build_metadata(build: &str) -> Result<(), String> {
    if build.is_empty() {
        return Err("empty build metadata".to_string());
    }
    for ident in build.split('.') {
        if ident.is_empty() {
            return Err(format!("empty segment in build metadata '{}'", build));
        }
        if !ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(format!("invalid character in build metadata '{}'", build));
        }
    }
    Ok(())
}

impl FromStr for Version {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err("empty version string".to_string());
        }

        // Strip and validate optional build metadata (+...) which is ignored for precedence.
        let without_build = match trimmed.split_once('+') {
            Some((before, build)) => {
                validate_build_metadata(build)?;
                before
            }
            None => trimmed,
        };

        // Split optional prerelease tag (-...).
        let (core, pre) = match without_build.split_once('-') {
            Some((core_part, pre_part)) => {
                validate_prerelease(pre_part)?;
                (core_part, Some(pre_part.to_string()))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major_s = parts
            .next()
            .ok_or_else(|| format!("invalid semver '{}': missing major", s))?;
        let minor_s = parts
            .next()
            .ok_or_else(|| format!("invalid semver '{}': missing minor", s))?;
        let patch_s = parts
            .next()
            .ok_or_else(|| format!("invalid semver '{}': missing patch", s))?;
        if parts.next().is_some() {
            return Err(format!(
                "invalid semver '{}': expected MAJOR.MINOR.PATCH",
                s
            ));
        }

        let major = parse_numeric_ident(major_s, "major")?;
        let minor = parse_numeric_ident(minor_s, "minor")?;
        let patch = parse_numeric_ident(patch_s, "patch")?;

        Ok(Version {
            major,
            minor,
            patch,
            pre,
        })
    }
}

/// Compare two purely numeric ASCII strings by integer value without overflow.
fn cmp_numeric_str(a: &str, b: &str) -> Ordering {
    let a_trimmed = a.trim_start_matches('0');
    let b_trimmed = b.trim_start_matches('0');
    a_trimmed
        .len()
        .cmp(&b_trimmed.len())
        .then_with(|| a_trimmed.cmp(b_trimmed))
        // Preserve Ord/Eq consistency even if manually constructed with leading zeros.
        .then_with(|| a.cmp(b))
}

/// SemVer 2.0.0 §11.4 prerelease precedence comparison.
fn cmp_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_iter = a.split('.');
    let mut b_iter = b.split('.');

    loop {
        match (a_iter.next(), b_iter.next()) {
            (Some(ai), Some(bi)) => {
                let a_num = !ai.is_empty() && ai.bytes().all(|c| c.is_ascii_digit());
                let b_num = !bi.is_empty() && bi.bytes().all(|c| c.is_ascii_digit());
                let ord = match (a_num, b_num) {
                    (true, true) => cmp_numeric_str(ai, bi),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => ai.cmp(bi),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // Release always has higher precedence than a prerelease of the same version.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// ============================================================================
// VersionReq & Comparators
// ============================================================================

/// Comparison operator for a single version constraint clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComparatorOp {
    Exact,
    Caret,
    Tilde,
    Gt,
    Gte,
    Lt,
    Lte,
    Wildcard,
}

/// A single parsed comparator inside a [`VersionReq`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparator {
    pub op: ComparatorOp,
    pub major: Option<u64>,
    pub minor: Option<u64>,
    pub patch: Option<u64>,
    pub pre: Option<String>,
}

impl Comparator {
    /// Check whether `v` satisfies this comparator's numeric/prerelease bounds
    /// (prerelease opt-in policy is enforced at the [`VersionReq`] level).
    fn matches_raw(&self, v: &Version) -> bool {
        match self.op {
            ComparatorOp::Wildcard => {
                if let Some(m) = self.major {
                    if v.major != m {
                        return false;
                    }
                    if let Some(n) = self.minor {
                        if v.minor != n {
                            return false;
                        }
                    }
                }
                true
            }
            ComparatorOp::Exact => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                if v.major != m {
                    return false;
                }
                if let Some(n) = self.minor {
                    if v.minor != n {
                        return false;
                    }
                    if let Some(p) = self.patch {
                        return v.patch == p && v.pre == self.pre;
                    }
                }
                true
            }
            ComparatorOp::Gt => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let bound = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        v > &bound
                    }
                    (Some(n), None) => (v.major, v.minor) > (m, n),
                    (None, _) => v.major > m,
                }
            }
            ComparatorOp::Gte => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let bound = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        v >= &bound
                    }
                    (Some(n), None) => (v.major, v.minor) >= (m, n),
                    (None, _) => v.major >= m,
                }
            }
            ComparatorOp::Lt => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let bound = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        v < &bound
                    }
                    (Some(n), None) => (v.major, v.minor) < (m, n),
                    (None, _) => v.major < m,
                }
            }
            ComparatorOp::Lte => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let bound = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        v <= &bound
                    }
                    (Some(n), None) => (v.major, v.minor) <= (m, n),
                    (None, _) => v.major <= m,
                }
            }
            ComparatorOp::Tilde => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let lower = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        v >= &lower && v.major == m && v.minor == n
                    }
                    (Some(n), None) => v.major == m && v.minor == n,
                    (None, _) => v.major == m,
                }
            }
            ComparatorOp::Caret => {
                let m = match self.major {
                    Some(m) => m,
                    None => return false,
                };
                match (self.minor, self.patch) {
                    (Some(n), Some(p)) => {
                        let lower = Version {
                            major: m,
                            minor: n,
                            patch: p,
                            pre: self.pre.clone(),
                        };
                        if v < &lower {
                            return false;
                        }
                        if m > 0 {
                            v.major == m
                        } else if n > 0 {
                            v.major == 0 && v.minor == n
                        } else {
                            // ^0.0.p -> >=0.0.p, <0.0.(p+1)
                            v.major == 0 && v.minor == 0 && v.patch == p
                        }
                    }
                    (Some(n), None) => {
                        if m > 0 {
                            v.major == m && v.minor >= n
                        } else if n > 0 {
                            v.major == 0 && v.minor == n
                        } else {
                            v.major == 0 && v.minor == 0
                        }
                    }
                    (None, _) => v.major == m,
                }
            }
        }
    }

    fn matches_pre_tuple(&self, v: &Version) -> bool {
        self.pre.is_some()
            && self.major == Some(v.major)
            && self.minor == Some(v.minor)
            && self.patch == Some(v.patch)
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.op {
            ComparatorOp::Wildcard => match (self.major, self.minor) {
                (None, _) => write!(f, "*"),
                (Some(m), None) => write!(f, "{}.*", m),
                (Some(m), Some(n)) => write!(f, "{}.{}.*", m, n),
            },
            _ => {
                let prefix = match self.op {
                    ComparatorOp::Exact => "=",
                    ComparatorOp::Caret => "^",
                    ComparatorOp::Tilde => "~",
                    ComparatorOp::Gt => ">",
                    ComparatorOp::Gte => ">=",
                    ComparatorOp::Lt => "<",
                    ComparatorOp::Lte => "<=",
                    ComparatorOp::Wildcard => "",
                };
                write!(f, "{}", prefix)?;
                if let Some(m) = self.major {
                    write!(f, "{}", m)?;
                    if let Some(n) = self.minor {
                        write!(f, ".{}", n)?;
                        if let Some(p) = self.patch {
                            write!(f, ".{}", p)?;
                            if let Some(pre) = &self.pre {
                                write!(f, "-{}", pre)?;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

fn is_wildcard_token(s: &str) -> bool {
    s == "*" || s == "x" || s == "X"
}

impl FromStr for Comparator {
    type Err = String;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let s = input.trim();
        if s.is_empty() {
            return Err("empty version comparator".to_string());
        }

        if is_wildcard_token(s) {
            return Ok(Comparator {
                op: ComparatorOp::Wildcard,
                major: None,
                minor: None,
                patch: None,
                pre: None,
            });
        }

        let (explicit_op, rest) = if let Some(r) = s.strip_prefix(">=") {
            (Some(ComparatorOp::Gte), r.trim())
        } else if let Some(r) = s.strip_prefix("<=") {
            (Some(ComparatorOp::Lte), r.trim())
        } else if let Some(r) = s.strip_prefix('>') {
            (Some(ComparatorOp::Gt), r.trim())
        } else if let Some(r) = s.strip_prefix('<') {
            (Some(ComparatorOp::Lt), r.trim())
        } else if let Some(r) = s.strip_prefix('=') {
            (Some(ComparatorOp::Exact), r.trim())
        } else if let Some(r) = s.strip_prefix('^') {
            (Some(ComparatorOp::Caret), r.trim())
        } else if let Some(r) = s.strip_prefix('~') {
            (Some(ComparatorOp::Tilde), r.trim())
        } else {
            (None, s)
        };

        if rest.is_empty() {
            return Err(format!("missing version in comparator '{}'", input));
        }

        // Strip and validate optional build metadata.
        let without_build = match rest.split_once('+') {
            Some((before, build)) => {
                validate_build_metadata(build)?;
                before
            }
            None => rest,
        };

        // Split optional prerelease tag.
        let (core, pre) = match without_build.split_once('-') {
            Some((core_part, pre_part)) => {
                validate_prerelease(pre_part)?;
                (core_part, Some(pre_part.to_string()))
            }
            None => (without_build, None),
        };

        let parts: Vec<&str> = core.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return Err(format!("invalid version comparator '{}'", input));
        }

        // Handle wildcard forms like `1.*` or `1.2.*`.
        let has_wildcard = parts.iter().any(|p| is_wildcard_token(p));
        if has_wildcard {
            if explicit_op.is_some() || pre.is_some() {
                return Err(format!(
                    "wildcard cannot be combined with operators or prerelease in '{}'",
                    input
                ));
            }
            match parts.as_slice() {
                [m, w] if is_wildcard_token(w) => {
                    let major = parse_numeric_ident(m, "major")?;
                    return Ok(Comparator {
                        op: ComparatorOp::Wildcard,
                        major: Some(major),
                        minor: None,
                        patch: None,
                        pre: None,
                    });
                }
                [m, n, w] if is_wildcard_token(w) => {
                    let major = parse_numeric_ident(m, "major")?;
                    let minor = parse_numeric_ident(n, "minor")?;
                    return Ok(Comparator {
                        op: ComparatorOp::Wildcard,
                        major: Some(major),
                        minor: Some(minor),
                        patch: None,
                        pre: None,
                    });
                }
                _ => {
                    return Err(format!("invalid wildcard comparator '{}'", input));
                }
            }
        }

        // Prerelease requires full MAJOR.MINOR.PATCH.
        if pre.is_some() && parts.len() != 3 {
            return Err(format!(
                "prerelease tag requires full MAJOR.MINOR.PATCH in '{}'",
                input
            ));
        }

        let major = parse_numeric_ident(parts[0], "major")?;
        let minor = if parts.len() >= 2 {
            Some(parse_numeric_ident(parts[1], "minor")?)
        } else {
            None
        };
        let patch = if parts.len() == 3 {
            Some(parse_numeric_ident(parts[2], "patch")?)
        } else {
            None
        };

        // Bare version requirements default to Caret (^) per UL_TOML_SPEC.md.
        let op = explicit_op.unwrap_or(ComparatorOp::Caret);

        Ok(Comparator {
            op,
            major: Some(major),
            minor,
            patch,
            pre,
        })
    }
}

/// A version requirement composed of one or more comma-separated [`Comparator`] clauses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    comparators: Vec<Comparator>,
}

impl VersionReq {
    /// Parse a version requirement string (e.g. `"^1.2.3"`, `">=1.2.0, <2.0.0"`, `"*"`).
    pub fn parse(input: &str) -> Result<Self, String> {
        input.parse()
    }

    /// Return the parsed comparators.
    pub fn comparators(&self) -> &[Comparator] {
        &self.comparators
    }

    /// Returns `true` if `v` satisfies every comparator in this requirement.
    ///
    /// Following Cargo/SemVer rules, a prerelease version only matches if at least one
    /// comparator explicitly names a prerelease tag on the same `(major, minor, patch)`.
    pub fn matches(&self, v: &Version) -> bool {
        if !self.comparators.iter().all(|c| c.matches_raw(v)) {
            return false;
        }
        if v.pre.is_some() {
            return self.comparators.iter().any(|c| c.matches_pre_tuple(v));
        }
        true
    }

    /// Select the highest matching version from `available`, or `None` if none match.
    pub fn select_best<'a>(&self, available: &'a [Version]) -> Option<&'a Version> {
        available.iter().filter(|v| self.matches(v)).max()
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (idx, comp) in self.comparators.iter().enumerate() {
            if idx > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", comp)?;
        }
        Ok(())
    }
}

impl FromStr for VersionReq {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err("empty version requirement".to_string());
        }
        let mut comparators = Vec::new();
        for clause in trimmed.split(',') {
            let clause = clause.trim();
            if clause.is_empty() {
                return Err(format!(
                    "empty constraint clause in version requirement '{}'",
                    s
                ));
            }
            comparators.push(clause.parse::<Comparator>()?);
        }
        Ok(VersionReq { comparators })
    }
}

// ============================================================================
// DependencySolver
// ============================================================================

/// Backtracking SemVer dependency solver that resolves transitive requirements
/// into a single consistent version per package in topological build order.
#[derive(Debug, Clone, Default)]
pub struct DependencySolver {
    /// Available packages: `name -> (version -> Vec<(dep_name, VersionReq)>)`.
    registry: BTreeMap<String, BTreeMap<Version, Vec<(String, VersionReq)>>>,
}

impl DependencySolver {
    /// Create an empty solver with no registered packages.
    pub fn new() -> Self {
        DependencySolver {
            registry: BTreeMap::new(),
        }
    }

    /// Register an available package release and its transitive dependencies.
    pub fn add_package(
        &mut self,
        name: impl Into<String>,
        version: Version,
        dependencies: Vec<(String, VersionReq)>,
    ) {
        self.registry
            .entry(name.into())
            .or_default()
            .insert(version, dependencies);
    }

    /// Resolve `root_deps` into an ordered list of `(package_name, Version)` pairs
    /// in topological build order (every dependency appears before packages depending on it).
    ///
    /// Returns descriptive errors for:
    /// - Missing packages: `package '<name>' not found`
    /// - Conflicting / unsatisfiable constraints: `no version of '<name>' satisfies ...`
    /// - Dependency cycles: `dependency cycle detected: a -> b -> a`
    pub fn resolve(&self, root_deps: &[(String, VersionReq)]) -> Result<Vec<(String, Version)>, String> {
        if root_deps.is_empty() {
            return Ok(Vec::new());
        }

        let mut constraints: BTreeMap<String, Vec<VersionReq>> = BTreeMap::new();
        for (name, req) in root_deps {
            constraints
                .entry(name.clone())
                .or_default()
                .push(req.clone());
        }

        let mut assigned: BTreeMap<String, Version> = BTreeMap::new();
        let mut last_error: Option<String> = None;

        if !self.backtrack(&mut assigned, &mut constraints, &mut last_error) {
            return Err(last_error.unwrap_or_else(|| {
                "failed to resolve dependency constraints".to_string()
            }));
        }

        self.topological_sort(&assigned)
    }

    fn backtrack(
        &self,
        assigned: &mut BTreeMap<String, Version>,
        constraints: &mut BTreeMap<String, Vec<VersionReq>>,
        last_error: &mut Option<String>,
    ) -> bool {
        // Choose the next unassigned package using minimum-remaining-values (MRV)
        // with deterministic lexicographical tie-breaking.
        let mut next_pkg: Option<(String, Vec<Version>)> = None;

        for (pkg_name, reqs) in constraints.iter() {
            if assigned.contains_key(pkg_name) {
                continue;
            }
            let Some(versions_map) = self.registry.get(pkg_name) else {
                *last_error = Some(format!("package '{}' not found", pkg_name));
                return false;
            };
            // Collect matching versions in descending order (prefer highest compatible).
            let candidates: Vec<Version> = versions_map
                .keys()
                .rev()
                .filter(|v| reqs.iter().all(|r| r.matches(v)))
                .cloned()
                .collect();

            if candidates.is_empty() {
                let req_summary = reqs
                    .iter()
                    .map(|r| r.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                *last_error = Some(format!(
                    "no version of '{}' satisfies {}",
                    pkg_name, req_summary
                ));
                return false;
            }

            let replace = match &next_pkg {
                None => true,
                Some((_, best_cands)) => candidates.len() < best_cands.len(),
            };
            if replace {
                next_pkg = Some((pkg_name.clone(), candidates));
            }
        }

        let Some((pkg_name, candidates)) = next_pkg else {
            // All constrained packages have been assigned consistent versions.
            return true;
        };

        for candidate in candidates {
            let deps = match self
                .registry
                .get(&pkg_name)
                .and_then(|m| m.get(&candidate))
            {
                Some(d) => d,
                None => continue,
            };

            // Forward-check against already-assigned packages.
            let mut conflict = false;
            for (dep_name, dep_req) in deps {
                if let Some(chosen) = assigned.get(dep_name) {
                    if !dep_req.matches(chosen) {
                        let mut all_reqs: Vec<String> = constraints
                            .get(dep_name)
                            .map(|v| v.iter().map(|r| r.to_string()).collect())
                            .unwrap_or_default();
                        all_reqs.push(dep_req.to_string());
                        *last_error = Some(format!(
                            "no version of '{}' satisfies {} (conflicts with selected {} {})",
                            dep_name,
                            all_reqs.join(", "),
                            dep_name,
                            chosen
                        ));
                        conflict = true;
                        break;
                    }
                }
            }
            if conflict {
                continue;
            }

            // Apply assignment and transitive constraints.
            assigned.insert(pkg_name.clone(), candidate.clone());
            let mut added_entries: Vec<(String, bool)> = Vec::with_capacity(deps.len());
            for (dep_name, dep_req) in deps {
                let existed = constraints.contains_key(dep_name);
                constraints
                    .entry(dep_name.clone())
                    .or_default()
                    .push(dep_req.clone());
                added_entries.push((dep_name.clone(), existed));
            }

            if self.backtrack(assigned, constraints, last_error) {
                return true;
            }

            // Undo assignment and constraints on backtrack.
            for (dep_name, existed) in added_entries.into_iter().rev() {
                if let Some(vec) = constraints.get_mut(&dep_name) {
                    vec.pop();
                    if !existed && vec.is_empty() {
                        constraints.remove(&dep_name);
                    }
                }
            }
            assigned.remove(&pkg_name);
        }

        false
    }

    fn topological_sort(
        &self,
        assigned: &BTreeMap<String, Version>,
    ) -> Result<Vec<(String, Version)>, String> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum State {
            Visiting,
            Visited,
        }

        fn dfs(
            node: &str,
            assigned: &BTreeMap<String, Version>,
            registry: &BTreeMap<String, BTreeMap<Version, Vec<(String, VersionReq)>>>,
            state: &mut BTreeMap<String, State>,
            stack: &mut Vec<String>,
            order: &mut Vec<(String, Version)>,
        ) -> Result<(), String> {
            match state.get(node) {
                Some(State::Visited) => return Ok(()),
                Some(State::Visiting) => {
                    let start = stack.iter().position(|n| n == node).unwrap_or(0);
                    let mut cycle: Vec<&str> =
                        stack[start..].iter().map(|s| s.as_str()).collect();
                    cycle.push(node);
                    return Err(format!(
                        "dependency cycle detected: {}",
                        cycle.join(" -> ")
                    ));
                }
                None => {}
            }

            state.insert(node.to_string(), State::Visiting);
            stack.push(node.to_string());

            let version = &assigned[node];
            if let Some(deps) = registry.get(node).and_then(|m| m.get(version)) {
                // Sort unique dependency names deterministically before traversing.
                let dep_names: BTreeSet<&str> = deps.iter().map(|(d, _)| d.as_str()).collect();
                for dep in dep_names {
                    if assigned.contains_key(dep) {
                        dfs(dep, assigned, registry, state, stack, order)?;
                    }
                }
            }

            stack.pop();
            state.insert(node.to_string(), State::Visited);
            order.push((node.to_string(), version.clone()));
            Ok(())
        }

        let mut state: BTreeMap<String, State> = BTreeMap::new();
        let mut stack: Vec<String> = Vec::new();
        let mut order: Vec<(String, Version)> = Vec::with_capacity(assigned.len());

        for name in assigned.keys() {
            if !state.contains_key(name) {
                dfs(name, assigned, &self.registry, &mut state, &mut stack, &mut order)?;
            }
        }

        Ok(order)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().expect("valid test version")
    }

    fn req(s: &str) -> VersionReq {
        s.parse().expect("valid test version req")
    }

    #[test]
    fn test_version_parsing_and_display() {
        let ver = v("1.2.3");
        assert_eq!(ver, Version::new(1, 2, 3));
        assert_eq!(ver.to_string(), "1.2.3");

        let pre = v("1.2.3-alpha.1");
        assert_eq!(pre, Version::with_pre(1, 2, 3, "alpha.1"));
        assert_eq!(pre.to_string(), "1.2.3-alpha.1");

        // Build metadata is accepted and stripped from precedence.
        let with_build = v("1.2.3-rc.2+build.456");
        assert_eq!(with_build, Version::with_pre(1, 2, 3, "rc.2"));

        // Invalid versions rejected.
        assert!(Version::parse("").is_err());
        assert!(Version::parse("1.2").is_err());
        assert!(Version::parse("1.2.3.4").is_err());
        assert!(Version::parse("01.2.3").is_err());
        assert!(Version::parse("1.02.3").is_err());
        assert!(Version::parse("1.2.3-").is_err());
        assert!(Version::parse("1.2.3-alpha..1").is_err());
        assert!(Version::parse("1.2.3-01").is_err());
        assert!(Version::parse("v1.2.3").is_err());
    }

    #[test]
    fn test_semver_prerelease_ordering() {
        // SemVer 2.0.0 §11 canonical precedence sequence:
        // 1.0.0-alpha < 1.0.0-alpha.1 < 1.0.0-alpha.beta < 1.0.0-beta
        // < 1.0.0-beta.2 < 1.0.0-beta.11 < 1.0.0-rc.1 < 1.0.0
        let ordered = [
            v("1.0.0-alpha"),
            v("1.0.0-alpha.1"),
            v("1.0.0-alpha.beta"),
            v("1.0.0-beta"),
            v("1.0.0-beta.2"),
            v("1.0.0-beta.11"),
            v("1.0.0-rc.1"),
            v("1.0.0"),
        ];

        for pair in ordered.windows(2) {
            assert!(
                pair[0] < pair[1],
                "expected {} < {}",
                pair[0],
                pair[1]
            );
        }

        // Numeric prerelease identifiers compare numerically (2 < 11, not lexicographically).
        assert!(v("1.0.0-beta.2") < v("1.0.0-beta.11"));
        // Numeric identifiers always have lower precedence than non-numeric identifiers.
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
    }

    #[test]
    fn test_caret_requirements_including_zero_major_edge_cases() {
        // Bare version defaults to Caret (^).
        let bare = req("1.2.3");
        assert_eq!(bare.comparators()[0].op, ComparatorOp::Caret);
        assert!(!bare.matches(&v("1.2.2")));
        assert!(bare.matches(&v("1.2.3")));
        assert!(bare.matches(&v("1.9.9")));
        assert!(!bare.matches(&v("2.0.0")));

        // ^0.2.3 -> >=0.2.3, <0.3.0
        let zero_minor = req("^0.2.3");
        assert!(!zero_minor.matches(&v("0.2.2")));
        assert!(zero_minor.matches(&v("0.2.3")));
        assert!(zero_minor.matches(&v("0.2.9")));
        assert!(!zero_minor.matches(&v("0.3.0")));
        assert!(!zero_minor.matches(&v("1.0.0")));

        // ^0.0.3 -> >=0.0.3, <0.0.4
        let zero_patch = req("^0.0.3");
        assert!(!zero_patch.matches(&v("0.0.2")));
        assert!(zero_patch.matches(&v("0.0.3")));
        assert!(!zero_patch.matches(&v("0.0.4")));
        assert!(!zero_patch.matches(&v("0.1.0")));

        // ^0.0.0 -> >=0.0.0, <0.0.1
        let all_zero = req("^0.0.0");
        assert!(all_zero.matches(&v("0.0.0")));
        assert!(!all_zero.matches(&v("0.0.1")));
    }

    #[test]
    fn test_tilde_exact_inequality_wildcard_and_compound_ranges() {
        // Tilde: ~1.2.3 -> >=1.2.3, <1.3.0
        let tilde = req("~1.2.3");
        assert!(!tilde.matches(&v("1.2.2")));
        assert!(tilde.matches(&v("1.2.3")));
        assert!(tilde.matches(&v("1.2.9")));
        assert!(!tilde.matches(&v("1.3.0")));

        // Exact: =1.2.3 (with optional space)
        let exact = req("= 1.2.3");
        assert!(exact.matches(&v("1.2.3")));
        assert!(!exact.matches(&v("1.2.4")));

        // Inequalities: >, >=, <, <=
        assert!(req(">1.0.0").matches(&v("1.0.1")));
        assert!(!req(">1.0.0").matches(&v("1.0.0")));
        assert!(req(">=1.0.0").matches(&v("1.0.0")));
        assert!(req("<2.0.0").matches(&v("1.9.9")));
        assert!(!req("<2.0.0").matches(&v("2.0.0")));
        assert!(req("<=2.0.0").matches(&v("2.0.0")));
        assert!(!req("<=2.0.0").matches(&v("2.0.1")));

        // Wildcards: *, 1.*, 1.2.*
        let any = req("*");
        assert!(any.matches(&v("0.0.1")));
        assert!(any.matches(&v("9.8.7")));
        assert!(!any.matches(&v("1.0.0-alpha.1"))); // prereleases require opt-in

        let major_wild = req("1.*");
        assert!(major_wild.matches(&v("1.0.0")));
        assert!(major_wild.matches(&v("1.9.5")));
        assert!(!major_wild.matches(&v("2.0.0")));

        // Compound range: >=1.2.0, <2.0.0
        let compound = req(">=1.2.0, <2.0.0");
        assert!(!compound.matches(&v("1.1.9")));
        assert!(compound.matches(&v("1.2.0")));
        assert!(compound.matches(&v("1.8.4")));
        assert!(!compound.matches(&v("2.0.0")));
        assert!(!compound.matches(&v("2.0.0-alpha.1")));

        // Prerelease opt-in matching
        let pre_req = req("^1.2.0-alpha.1");
        assert!(pre_req.matches(&v("1.2.0-alpha.1")));
        assert!(pre_req.matches(&v("1.2.0-beta.1")));
        assert!(pre_req.matches(&v("1.2.0")));
        assert!(pre_req.matches(&v("1.5.0")));
        assert!(!pre_req.matches(&v("1.3.0-alpha.1")));

        // select_best picks highest matching release
        let available = vec![
            v("1.0.0"),
            v("1.2.0"),
            v("1.9.0"),
            v("1.9.5-rc.1"),
            v("2.0.0"),
        ];
        assert_eq!(compound.select_best(&available), Some(&v("1.9.0")));
    }

    #[test]
    fn test_transitive_resolution_and_backtracking() {
        let mut solver = DependencySolver::new();

        // a 1.1.0 requires c ^2.0.0, while a 1.0.0 requires c ^1.0.0.
        // b 1.0.0 requires c ^1.0.0.
        // Backtracking must reject a 1.1.0 and select a 1.0.0 + b 1.0.0 + c 1.2.0.
        solver.add_package("a", v("1.1.0"), vec![("c".into(), req("^2.0.0"))]);
        solver.add_package("a", v("1.0.0"), vec![("c".into(), req("^1.0.0"))]);
        solver.add_package("b", v("1.0.0"), vec![("c".into(), req("^1.0.0"))]);
        solver.add_package("c", v("1.0.0"), vec![]);
        solver.add_package("c", v("1.2.0"), vec![]);
        solver.add_package("c", v("2.0.0"), vec![]);

        let plan = solver
            .resolve(&[("a".into(), req("^1.0.0")), ("b".into(), req("^1.0.0"))])
            .expect("should resolve via backtracking");

        // c must appear before both a and b in topological build order.
        let pos_c = plan.iter().position(|(n, _)| n == "c").unwrap();
        let pos_a = plan.iter().position(|(n, _)| n == "a").unwrap();
        let pos_b = plan.iter().position(|(n, _)| n == "b").unwrap();
        assert!(pos_c < pos_a);
        assert!(pos_c < pos_b);

        let resolved_map: BTreeMap<String, Version> = plan.into_iter().collect();
        assert_eq!(resolved_map["a"], v("1.0.0"));
        assert_eq!(resolved_map["b"], v("1.0.0"));
        assert_eq!(resolved_map["c"], v("1.2.0"));
    }

    #[test]
    fn test_diamond_conflict_detection() {
        let mut solver = DependencySolver::new();
        solver.add_package("a", v("1.0.0"), vec![("shared".into(), req("^1.0.0"))]);
        solver.add_package("b", v("1.0.0"), vec![("shared".into(), req("^2.0.0"))]);
        solver.add_package("shared", v("1.0.0"), vec![]);
        solver.add_package("shared", v("2.0.0"), vec![]);

        let err = solver
            .resolve(&[("a".into(), req("^1.0.0")), ("b".into(), req("^1.0.0"))])
            .expect_err("diamond conflict must fail");
        assert!(
            err.contains("no version of 'shared' satisfies"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_missing_package_detection() {
        let mut solver = DependencySolver::new();
        solver.add_package("app", v("1.0.0"), vec![("ghost".into(), req("^1.0.0"))]);

        let err = solver
            .resolve(&[("app".into(), req("^1.0.0"))])
            .expect_err("missing package must fail");
        assert_eq!(err, "package 'ghost' not found");
    }

    #[test]
    fn test_cycle_detection() {
        let mut solver = DependencySolver::new();
        solver.add_package("alpha", v("1.0.0"), vec![("beta".into(), req("^1.0.0"))]);
        solver.add_package("beta", v("1.0.0"), vec![("gamma".into(), req("^1.0.0"))]);
        solver.add_package("gamma", v("1.0.0"), vec![("alpha".into(), req("^1.0.0"))]);

        let err = solver
            .resolve(&[("alpha".into(), req("^1.0.0"))])
            .expect_err("cyclic graph must fail");
        assert!(
            err.starts_with("dependency cycle detected:"),
            "unexpected error: {}",
            err
        );
        assert!(err.contains("alpha -> beta -> gamma -> alpha"));
    }
}
