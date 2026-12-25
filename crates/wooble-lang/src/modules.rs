use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use wooble_types::LangDiagnostic;

use crate::ast::{FileDecl, Item, Program};
use crate::parser;

/// Maximum generic cosmetic selectors retained per list so Stylo CSS matching stays fast.
const MAX_GENERIC_COSMETIC_SELECTORS: usize = 320;

/// Maximum size for imported `.wbl` modules (2 MiB).
const MAX_MODULE_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum size for blocklist files (32 MiB).
const MAX_BLOCKLIST_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum nested import chain depth.
const MAX_IMPORT_DEPTH: usize = 32;

/// Maximum total `import` / `blocklist` directives processed in a single load to prevent DAG bombs.
const MAX_TOTAL_IMPORTS: usize = 128;

/// Monotonic sequence counter for collision-free temporary cache files within a process.
static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Built-in high-precision cosmetic ad-container selectors (zero false positives, fast Stylo match).
const BUILTIN_COSMETIC_SELECTORS: &[&str] = &[
    "ins.adsbygoogle",
    ".adsbygoogle",
    "[id^=\"google_ads_iframe\"]",
    "[id^=\"div-gpt-ad\"]",
    "iframe[src*=\"doubleclick.net\"]",
    "iframe[src*=\"googlesyndication.com\"]",
    "iframe[src*=\"amazon-adsystem.com\"]",
    "iframe[src*=\"taboola.com\"]",
    "iframe[src*=\"outbrain.com\"]",
    ".taboola-container",
    "#taboola-below-article-thumbnails",
    ".OUTBRAIN",
    "[data-ad-slot]",
    "[data-google-query-id]",
    "ytd-ad-slot-renderer",
    "ytd-promoted-sparkles-web-renderer",
    "ytd-display-ad-renderer",
    "ytd-banner-promo-renderer",
    "#player-ads",
    ".ytp-ad-overlay-container",
];

/// Compact sorted domain set packed into a single contiguous byte buffer and
/// end-offset table (2 heap allocations total instead of one per domain).
#[derive(Debug, Default)]
struct CompactDomainSet {
    bytes: Box<[u8]>,
    ends: Box<[u32]>,
}

impl CompactDomainSet {
    fn from_sorted_iter<'a>(domains: impl IntoIterator<Item = &'a str>) -> Self {
        let mut bytes = Vec::new();
        let mut ends = Vec::new();
        for domain in domains {
            if bytes.len() + domain.len() > u32::MAX as usize {
                break;
            }
            bytes.extend_from_slice(domain.as_bytes());
            ends.push(bytes.len() as u32);
        }
        Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        }
    }

    fn from_btree(set: BTreeSet<String>) -> Self {
        let total_bytes: usize = set.iter().map(String::len).sum();
        let mut bytes = Vec::with_capacity(total_bytes);
        let mut ends = Vec::with_capacity(set.len());
        for domain in &set {
            if bytes.len() + domain.len() > u32::MAX as usize {
                break;
            }
            bytes.extend_from_slice(domain.as_bytes());
            ends.push(bytes.len() as u32);
        }
        Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        }
    }

    #[inline]
    fn get(&self, index: usize) -> &[u8] {
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1] as usize
        };
        let end = self.ends[index] as usize;
        &self.bytes[start..end]
    }

    fn contains(&self, needle: &str) -> bool {
        let target = needle.as_bytes();
        let mut lo = 0usize;
        let mut hi = self.ends.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.get(mid).cmp(target) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return true,
            }
        }
        false
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    fn heap_bytes(&self) -> usize {
        self.bytes.len() + self.ends.len() * std::mem::size_of::<u32>()
    }

    fn merge(a: Self, b: Self) -> Self {
        if a.len() == 0 {
            return b;
        }
        if b.len() == 0 {
            return a;
        }
        let mut bytes = Vec::with_capacity(a.bytes.len() + b.bytes.len());
        let mut ends = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0usize, 0usize);
        while i < a.len() || j < b.len() {
            let next = match (i < a.len(), j < b.len()) {
                (true, true) => match a.get(i).cmp(b.get(j)) {
                    Ordering::Less => {
                        let s = a.get(i);
                        i += 1;
                        s
                    }
                    Ordering::Greater => {
                        let s = b.get(j);
                        j += 1;
                        s
                    }
                    Ordering::Equal => {
                        let s = a.get(i);
                        i += 1;
                        j += 1;
                        s
                    }
                },
                (true, false) => {
                    let s = a.get(i);
                    i += 1;
                    s
                }
                (false, true) => {
                    let s = b.get(j);
                    j += 1;
                    s
                }
                (false, false) => break,
            };
            if bytes.len() + next.len() > u32::MAX as usize {
                break;
            }
            bytes.extend_from_slice(next);
            ends.push(bytes.len() as u32);
        }
        Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        }
    }
}

/// Compact cosmetic element-hiding rules (`##selector`, `domain##selector`, `domain#@#selector`).
#[derive(Debug, Default)]
pub(super) struct CosmeticRules {
    generic: Vec<String>,
    domain_hide: BTreeMap<String, Vec<String>>,
    domain_allow: BTreeMap<String, Vec<String>>,
}

impl CosmeticRules {
    fn merge(&mut self, other: Self) {
        if !other.generic.is_empty() {
            let mut seen: HashSet<String> = self.generic.iter().cloned().collect();
            for sel in other.generic {
                if self.generic.len() >= MAX_GENERIC_COSMETIC_SELECTORS {
                    break;
                }
                if seen.insert(sel.clone()) {
                    self.generic.push(sel);
                }
            }
        }
        for (domain, selectors) in other.domain_hide {
            let entry = self.domain_hide.entry(domain).or_default();
            for sel in selectors {
                if !entry.contains(&sel) {
                    entry.push(sel);
                }
            }
        }
        for (domain, selectors) in other.domain_allow {
            let entry = self.domain_allow.entry(domain).or_default();
            for sel in selectors {
                if !entry.contains(&sel) {
                    entry.push(sel);
                }
            }
        }
    }

    pub(super) fn rule_count(&self) -> usize {
        self.generic.len()
            + self.domain_hide.values().map(Vec::len).sum::<usize>()
            + self.domain_allow.values().map(Vec::len).sum::<usize>()
    }

    fn heap_bytes(&self) -> usize {
        let generic_bytes: usize = self.generic.iter().map(|s| s.len() + 24).sum();
        let hide_bytes: usize = self
            .domain_hide
            .iter()
            .map(|(k, v)| k.len() + 24 + v.iter().map(|s| s.len() + 24).sum::<usize>())
            .sum();
        let allow_bytes: usize = self
            .domain_allow
            .iter()
            .map(|(k, v)| k.len() + 24 + v.iter().map(|s| s.len() + 24).sum::<usize>())
            .sum();
        generic_bytes + hide_bytes + allow_bytes
    }

    /// Generate a pure CSS `UserStyleSheet` hiding matched ad/tracker containers for `host`.
    #[cfg(test)]
    pub(super) fn css_for_host(&self, host: &str, include_builtins: bool) -> Option<String> {
        Self::css_for_host_combined(self, None, host, include_builtins)
    }

    /// Generate a combined pure CSS `UserStyleSheet` from `self` and an optional `secondary` rule set,
    /// merging `domain_allow` exceptions from both so exceptions in either list suppress rules in both
    /// as well as built-in cosmetic selectors.
    pub(super) fn css_for_host_combined(
        &self,
        secondary: Option<&Self>,
        host: &str,
        include_builtins: bool,
    ) -> Option<String> {
        let host = host.trim().trim_end_matches('.');
        if host.is_empty() {
            return None;
        }
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower == "127.0.0.1" {
            return None;
        }
        let suffixes: Vec<&str> = std::iter::successors(Some(lower.as_str()), |h| {
            h.split_once('.').map(|(_, parent)| parent)
        })
        .collect();

        let mut excluded: HashSet<&str> = HashSet::new();
        for rules in std::iter::once(self).chain(secondary) {
            for suffix in &suffixes {
                if let Some(allowed) = rules.domain_allow.get(*suffix) {
                    for sel in allowed {
                        excluded.insert(sel.as_str());
                    }
                }
            }
        }
        if excluded.contains("*") {
            return None;
        }

        let mut selectors: Vec<&str> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        if include_builtins {
            for &sel in BUILTIN_COSMETIC_SELECTORS {
                if !excluded.contains(sel) && seen.insert(sel) {
                    selectors.push(sel);
                }
            }
        }
        for rules in std::iter::once(self).chain(secondary) {
            for sel in &rules.generic {
                let s = sel.as_str();
                if !excluded.contains(s) && seen.insert(s) {
                    selectors.push(s);
                }
            }
        }
        for rules in std::iter::once(self).chain(secondary) {
            for suffix in &suffixes {
                if let Some(specific) = rules.domain_hide.get(*suffix) {
                    for sel in specific {
                        let s = sel.as_str();
                        if !excluded.contains(s) && seen.insert(s) {
                            selectors.push(s);
                        }
                    }
                }
            }
        }

        if selectors.is_empty() {
            return None;
        }

        let mut css = String::with_capacity(selectors.len() * 28);
        for chunk in selectors.chunks(48) {
            css.push_str(&chunk.join(", "));
            css.push_str(" { display: none !important; visibility: hidden !important; }\n");
        }
        Some(css)
    }
}

#[derive(Debug, Default)]
pub(super) struct DomainRules {
    blocked: CompactDomainSet,
    /// `||domain^$third-party`: blocked only when another site requests it.
    third_party: CompactDomainSet,
    allowed: CompactDomainSet,
    cosmetic: CosmeticRules,
}

impl DomainRules {
    pub(super) fn blocks(&self, host: &str, is_third_party: bool) -> bool {
        if self.blocked_count() == 0 {
            return false;
        }
        let host = host.trim_end_matches('.');
        let normalized;
        let host = if host.bytes().any(|b| b.is_ascii_uppercase()) {
            normalized = host.to_ascii_lowercase();
            normalized.as_str()
        } else {
            host
        };
        let suffixes = std::iter::successors(Some(host), |h| {
            h.split_once('.').map(|(_, parent)| parent)
        });
        !suffixes.clone().any(|suffix| self.allowed.contains(suffix))
            && suffixes
                .into_iter()
                .any(|suffix| {
                    self.blocked.contains(suffix)
                        || (is_third_party && self.third_party.contains(suffix))
                })
    }

    pub(super) fn allows(&self, host: &str) -> bool {
        if self.allowed.len() == 0 {
            return false;
        }
        let host = host.trim_end_matches('.');
        let normalized;
        let host = if host.bytes().any(|b| b.is_ascii_uppercase()) {
            normalized = host.to_ascii_lowercase();
            normalized.as_str()
        } else {
            host
        };
        std::iter::successors(Some(host), |h| h.split_once('.').map(|(_, parent)| parent))
            .any(|suffix| self.allowed.contains(suffix))
    }

    pub(super) fn combined_cosmetic_css(
        &self,
        other: &Self,
        host: &str,
        include_builtins: bool,
    ) -> Option<String> {
        self.cosmetic
            .css_for_host_combined(Some(&other.cosmetic), host, include_builtins)
    }

    pub(super) fn blocked_count(&self) -> usize {
        self.blocked.len() + self.third_party.len()
    }

    pub(super) fn allowed_count(&self) -> usize {
        self.allowed.len()
    }

    pub(super) fn cosmetic_count(&self) -> usize {
        self.cosmetic.rule_count()
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.blocked.heap_bytes()
            + self.third_party.heap_bytes()
            + self.allowed.heap_bytes()
            + self.cosmetic.heap_bytes()
    }

    pub(super) fn merge_from(&mut self, other: Self) {
        self.blocked = CompactDomainSet::merge(std::mem::take(&mut self.blocked), other.blocked);
        self.third_party =
            CompactDomainSet::merge(std::mem::take(&mut self.third_party), other.third_party);
        self.allowed = CompactDomainSet::merge(std::mem::take(&mut self.allowed), other.allowed);
        self.cosmetic.merge(other.cosmetic);
    }
}

#[derive(Default)]
struct DomainRulesBuilder {
    blocked: BTreeSet<String>,
    third_party: BTreeSet<String>,
    allowed: BTreeSet<String>,
    generic_cosmetic: BTreeSet<String>,
    domain_hide: BTreeMap<String, BTreeSet<String>>,
    domain_allow: BTreeMap<String, BTreeSet<String>>,
}

enum CosmeticLine<'a> {
    Extended,
    Exception { domains: &'a str, selector: &'a str },
    Hide { domains: &'a str, selector: &'a str },
}

/// Split a cosmetic / extended ABP/uBO/AdGuard rule at the first `#` separator.
/// Checks extended rules (`#?#`, `#$#`, `#@?#`, `#@$#`, `#%#`, `#@%#`, `#@$?#`, `#$?#`)
/// and respects whichever of `##` or `#@#` occurs first.
fn split_cosmetic_rule(line: &str) -> Option<CosmeticLine<'_>> {
    let hash = line.find('#')?;
    let domains = &line[..hash];
    let rest = &line[hash..];
    // Inline `# comment` after hosts-file entries always has whitespace before `#`.
    if !domains.is_empty() && domains.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    for prefix in ["#@$?#", "#@?#", "#@$#", "#@%#", "#$?#", "#?#", "#$#", "#%#"] {
        if rest.starts_with(prefix) {
            return Some(CosmeticLine::Extended);
        }
    }
    if let Some(selector) = rest.strip_prefix("#@#") {
        return Some(CosmeticLine::Exception { domains, selector });
    }
    if let Some(selector) = rest.strip_prefix("##") {
        return Some(CosmeticLine::Hide { domains, selector });
    }
    None
}

impl DomainRulesBuilder {
    fn add(&mut self, source: &str) {
        for line in source.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
                continue;
            }
            if let Some(cosmetic_line) = split_cosmetic_rule(line) {
                match cosmetic_line {
                    CosmeticLine::Extended => {}
                    CosmeticLine::Exception { domains, selector } => {
                        if is_safe_cosmetic_selector(selector) {
                            let sel = selector.trim();
                            for raw_domain in domains.split(',') {
                                let d = raw_domain.trim();
                                // Skip negated domains in `#@#` (`~example.com#@#.ad` excludes `example.com`
                                // from the exception rather than allowlisting it).
                                if d.starts_with('~') {
                                    continue;
                                }
                                if is_valid_domain(d) {
                                    self.domain_allow
                                        .entry(d.to_ascii_lowercase())
                                        .or_default()
                                        .insert(sel.to_string());
                                }
                            }
                        }
                    }
                    CosmeticLine::Hide { domains, selector } => {
                        if is_safe_cosmetic_selector(selector) {
                            let sel = selector.trim();
                            if domains.is_empty() {
                                if self.generic_cosmetic.len() < MAX_GENERIC_COSMETIC_SELECTORS
                                    && is_fast_generic_selector(sel)
                                {
                                    self.generic_cosmetic.insert(sel.to_string());
                                }
                            } else {
                                let mut saw_positive = false;
                                let mut added_negated = false;
                                for raw_domain in domains.split(',') {
                                    let d = raw_domain.trim();
                                    if d.is_empty() {
                                        continue;
                                    }
                                    if let Some(negated) = d.strip_prefix('~') {
                                        if is_valid_domain(negated) {
                                            added_negated = true;
                                            self.domain_allow
                                                .entry(negated.to_ascii_lowercase())
                                                .or_default()
                                                .insert(sel.to_string());
                                        }
                                    } else {
                                        saw_positive = true;
                                        if is_valid_domain(d) {
                                            self.domain_hide
                                                .entry(d.to_ascii_lowercase())
                                                .or_default()
                                                .insert(sel.to_string());
                                        }
                                    }
                                }
                                // Negated-only hiding rule (`~example.com##.ad`) applies generically
                                // everywhere except the excluded domains.
                                if !saw_positive
                                    && added_negated
                                    && self.generic_cosmetic.len() < MAX_GENERIC_COSMETIC_SELECTORS
                                    && is_fast_generic_selector(sel)
                                {
                                    self.generic_cosmetic.insert(sel.to_string());
                                }
                            }
                        }
                    }
                }
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("@@||") {
                if let Some(domain) = extract_abp_domain(rest)
                    && is_valid_domain(domain)
                {
                    self.allowed.insert(domain.to_ascii_lowercase());
                }
            } else if let Some(rest) = line.strip_prefix("||") {
                let (set, domain) = match rest.split_once("^$") {
                    Some((domain, "third-party" | "3p")) => (&mut self.third_party, Some(domain)),
                    _ => (&mut self.blocked, extract_abp_domain(rest)),
                };
                if let Some(domain) = domain
                    && is_valid_domain(domain)
                {
                    set.insert(domain.to_ascii_lowercase());
                }
            } else {
                let content = line.split('#').next().unwrap_or("").trim();
                let mut words = content.split_whitespace();
                if let Some(first) = words.next() {
                    if first.parse::<std::net::IpAddr>().is_ok() {
                        for host in words {
                            if is_valid_domain(host) {
                                self.blocked.insert(host.to_ascii_lowercase());
                            }
                        }
                    } else if words.next().is_none() && is_valid_domain(first) {
                        self.blocked.insert(first.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    fn finish(self) -> DomainRules {
        DomainRules {
            blocked: CompactDomainSet::from_btree(self.blocked),
            third_party: CompactDomainSet::from_btree(self.third_party),
            allowed: CompactDomainSet::from_btree(self.allowed),
            cosmetic: CosmeticRules {
                generic: self.generic_cosmetic.into_iter().collect(),
                domain_hide: self
                    .domain_hide
                    .into_iter()
                    .map(|(k, v)| (k, v.into_iter().collect()))
                    .collect(),
                domain_allow: self
                    .domain_allow
                    .into_iter()
                    .map(|(k, v)| (k, v.into_iter().collect()))
                    .collect(),
            },
        }
    }
}

/// Validate a CSS cosmetic selector so extended uBlock procedural syntax (`:has-text`, `+js`,
/// `:xpath`, `{...}`) and CSS injection (`@import`, `;`, comments, malformed commas/pseudos)
/// are safely ignored and cannot break or corrupt the injected `UserStyleSheet`.
/// Selectors share one rule, so a pseudo-class the engine does not know would drop its neighbours.
fn is_safe_cosmetic_selector(selector: &str) -> bool {
    const PSEUDO: &[&str] = &[
        "active", "after", "before", "checked", "disabled", "empty", "enabled", "first-child",
        "first-of-type", "focus", "hover", "is", "last-child", "last-of-type", "link", "not",
        "nth-child", "nth-last-child", "nth-last-of-type", "nth-of-type", "only-child",
        "only-of-type", "root", "visited", "where",
    ];
    let s = selector.trim();
    if s.is_empty() || s.len() > 160 {
        return false;
    }
    if s.chars().any(char::is_control)
        || s.contains(['{', '}', '\\', ';'])
        || s.contains("/*")
        || s.contains("*/")
        || s.contains("+js(")
    {
        return false;
    }
    // Reject unbalanced brackets/parens/quotes, invalid `^`, empty comma segments, and invalid `:` chains.
    let bytes = s.as_bytes();
    let mut parens = 0i32;
    let mut brackets = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut expect_segment = true;
    for (at, ch) in s.char_indices() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else if ch == '@' && brackets == 0 {
                return false;
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '@' && brackets == 0 {
                return false;
            }
            continue;
        }
        match ch {
            '@' => return false,
            c if c.is_whitespace() => {}
            ':' if brackets == 0 => {
                if at > 0 && bytes[at - 1] == b':' {
                    continue;
                }
                let colons = bytes[at..].iter().take_while(|&&b| b == b':').count();
                if colons > 2 {
                    return false;
                }
                let rest = &s[at + colons..];
                let end = rest
                    .find(|c: char| c != '-' && !c.is_alphanumeric())
                    .unwrap_or(rest.len());
                if end == 0 || !PSEUDO.contains(&rest[..end].to_ascii_lowercase().as_str()) {
                    return false;
                }
                expect_segment = false;
            }
            '^' => {
                // `^=` is valid only inside attribute selectors `[attr^="val"]`.
                if brackets == 0 || bytes.get(at + 1) != Some(&b'=') {
                    return false;
                }
                expect_segment = false;
            }
            ',' if brackets == 0 => {
                if expect_segment {
                    return false;
                }
                expect_segment = true;
            }
            '\'' => {
                in_single = true;
                expect_segment = false;
            }
            '"' => {
                in_double = true;
                expect_segment = false;
            }
            '(' => {
                parens += 1;
                if brackets == 0 {
                    expect_segment = true;
                }
            }
            ')' => {
                if brackets == 0 && expect_segment {
                    return false;
                }
                parens -= 1;
                if parens < 0 {
                    return false;
                }
                expect_segment = false;
            }
            '[' => {
                brackets += 1;
                expect_segment = false;
            }
            ']' => {
                brackets -= 1;
                if brackets < 0 {
                    return false;
                }
                expect_segment = false;
            }
            _ => {
                expect_segment = false;
            }
        }
    }
    !in_single && !in_double && parens == 0 && brackets == 0 && !expect_segment
}

/// Only retain simple, fast ID/class/attribute selectors for global generic hiding so
/// every page avoids expensive universal or deep descendant selector matching.
fn is_fast_generic_selector(selector: &str) -> bool {
    let first = selector.as_bytes().first().copied().unwrap_or(0);
    matches!(first, b'#' | b'.' | b'[') && !selector.contains(' ') && !selector.contains('>')
}

/// Extract a pure domain rule from EasyList/AdBlock-Plus `||domain^` (or `||domain^$options`
/// without path/element-hiding patterns, ignoring rules restricted to specific domains/types).
fn extract_abp_domain(rest: &str) -> Option<&str> {
    if let Some(domain) = rest.strip_suffix('^') {
        return Some(domain);
    }
    if let Some((domain, opts)) = rest.split_once("^$") {
        if matches!(opts, "all" | "document") {
            return Some(domain);
        }
    }
    None
}

fn is_valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && domain
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-'))
        && domain.parse::<std::net::IpAddr>().is_err()
}

struct LoadState {
    root_dir_raw: PathBuf,
    canonical_root: Option<PathBuf>,
    stack: Vec<PathBuf>,
    visited_modules: HashSet<PathBuf>,
    visited_blocklists: HashSet<PathBuf>,
    total_imports: usize,
}

impl LoadState {
    fn canonical_root(&mut self, file: &FileDecl) -> Result<PathBuf, Vec<LangDiagnostic>> {
        if let Some(root) = &self.canonical_root {
            return Ok(root.clone());
        }
        let canonical = self
            .root_dir_raw
            .canonicalize()
            .map_err(|error| diagnostic(file, format!("{}: {error}", self.root_dir_raw.display())))?;
        self.canonical_root = Some(canonical.clone());
        Ok(canonical)
    }
}

pub(super) fn load(
    source: &str,
    path: &Path,
) -> Result<(Program, DomainRules), Vec<LangDiagnostic>> {
    let root_dir_raw = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let canonical_root = root_dir_raw.canonicalize().ok();
    let root_file = match (&canonical_root, path.file_name()) {
        (Some(root), Some(name)) => root.join(name),
        _ => path.canonicalize().unwrap_or_else(|_| path.to_path_buf()),
    };
    let mut state = LoadState {
        root_dir_raw,
        canonical_root,
        stack: vec![root_file],
        visited_modules: HashSet::new(),
        visited_blocklists: HashSet::new(),
        total_imports: 0,
    };
    let mut items = Vec::new();
    let mut rules = DomainRules::default();
    expand(source, &mut state, &mut items, &mut rules)?;
    Ok((Program { items }, rules))
}

/// Load and merge external managed filter list files (e.g. downloaded EasyList / EasyPrivacy)
/// utilizing the same `.wooble-cache` accelerator.
pub(super) fn load_managed_files(paths: &[PathBuf]) -> DomainRules {
    let mut merged = DomainRules::default();
    for path in paths {
        if let Ok(text) = read_bounded(path, MAX_BLOCKLIST_BYTES) {
            let cache_dir = path.parent().map(|parent| parent.join(".wooble-cache"));
            let compiled = load_domain_cache(cache_dir.as_deref(), path, &text);
            merged.merge_from(compiled);
        }
    }
    merged
}

fn expand(
    source: &str,
    state: &mut LoadState,
    items: &mut Vec<Item>,
    rules: &mut DomainRules,
) -> Result<(), Vec<LangDiagnostic>> {
    let path = state.stack.last().expect("module stack has a root").clone();
    let program = parser::parse(source).map_err(|mut diagnostics| {
        if state.stack.len() > 1 {
            for diagnostic in &mut diagnostics {
                diagnostic.message = format!("{}: {}", path.display(), diagnostic.message);
            }
        }
        diagnostics
    })?;
    for item in program.items {
        match item {
            Item::Import(file) => {
                state.total_imports += 1;
                if state.total_imports > MAX_TOTAL_IMPORTS {
                    return Err(diagnostic(
                        &file,
                        format!("too many imports (maximum {MAX_TOTAL_IMPORTS})"),
                    ));
                }
                let root_dir = state.canonical_root(&file)?;
                let module = resolve(&root_dir, &path, &file)?;
                if state.stack.contains(&module) || state.stack.len() >= MAX_IMPORT_DEPTH {
                    return Err(diagnostic(
                        &file,
                        format!("cyclic or too deeply nested import {}", module.display()),
                    ));
                }
                if !state.visited_modules.insert(module.clone()) {
                    continue;
                }
                let source = read(&module, &file, MAX_MODULE_BYTES)?;
                state.stack.push(module);
                expand(&source, state, items, rules)?;
                state.stack.pop();
            }
            Item::Blocklist(file) => {
                state.total_imports += 1;
                if state.total_imports > MAX_TOTAL_IMPORTS {
                    return Err(diagnostic(
                        &file,
                        format!("too many imports (maximum {MAX_TOTAL_IMPORTS})"),
                    ));
                }
                let root_dir = state.canonical_root(&file)?;
                let list = resolve(&root_dir, &path, &file)?;
                if !state.visited_blocklists.insert(list.clone()) {
                    continue;
                }
                let text = read(&list, &file, MAX_BLOCKLIST_BYTES)?;
                let cache_dir = root_dir.join(".wooble-cache");
                let compiled = load_domain_cache(Some(&cache_dir), &list, &text);
                rules.merge_from(compiled);
            }
            item => items.push(item),
        }
    }
    Ok(())
}

fn load_domain_cache(cache_dir: Option<&Path>, path: &Path, text: &str) -> DomainRules {
    let Some(directory) = cache_dir else {
        let mut builder = DomainRulesBuilder::default();
        builder.add(text);
        return builder.finish();
    };
    let mut id = DefaultHasher::new();
    path.hash(&mut id);
    let cache = directory.join(format!("{:016x}.domains", id.finish()));
    let mut digest = DefaultHasher::new();
    text.hash(&mut digest);
    let header = format!("wooble-domains-5 {:016x}\n", digest.finish());
    if let Ok(contents) = read_bounded(&cache, MAX_BLOCKLIST_BYTES)
        && let Some(compiled) = contents.strip_prefix(&header)
        && let Some(rules) = parse_sorted_cache(compiled)
    {
        return rules;
    }
    let mut builder = DomainRulesBuilder::default();
    builder.add(text);
    let rules = builder.finish();
    let _ = write_domain_cache(directory, &cache, &header, &rules);
    rules
}

fn parse_sorted_cache(body: &str) -> Option<DomainRules> {
    let mut blocked = Vec::new();
    let mut third_party = Vec::new();
    let mut allowed = Vec::new();
    let mut cosmetic = CosmeticRules::default();
    for line in body.lines() {
        if line.is_empty() {
            return None;
        }
        if let Some(domain) = line.strip_prefix("@@||").and_then(|s| s.strip_suffix('^')) {
            if !is_valid_domain(domain) || allowed.last().is_some_and(|&prev| prev >= domain) {
                return None;
            }
            allowed.push(domain);
        } else if let Some(domain) = line.strip_prefix("||").and_then(|s| s.strip_suffix('^')) {
            if !is_valid_domain(domain) || blocked.last().is_some_and(|&prev| prev >= domain) {
                return None;
            }
            blocked.push(domain);
        } else if let Some(domain) = line
            .strip_prefix("||")
            .and_then(|s| s.strip_suffix("^$third-party"))
        {
            if !is_valid_domain(domain) || third_party.last().is_some_and(|&prev| prev >= domain) {
                return None;
            }
            third_party.push(domain);
        } else if let Some(cosmetic_line) = split_cosmetic_rule(line) {
            match cosmetic_line {
                CosmeticLine::Hide {
                    domains: "",
                    selector,
                } => {
                    if !is_safe_cosmetic_selector(selector)
                        || !is_fast_generic_selector(selector)
                        || cosmetic.generic.len() >= MAX_GENERIC_COSMETIC_SELECTORS
                    {
                        return None;
                    }
                    cosmetic.generic.push(selector.to_string());
                }
                CosmeticLine::Hide { domains, selector } => {
                    if !is_valid_domain(domains) || !is_safe_cosmetic_selector(selector) {
                        return None;
                    }
                    cosmetic
                        .domain_hide
                        .entry(domains.to_string())
                        .or_default()
                        .push(selector.to_string());
                }
                CosmeticLine::Exception { domains, selector } => {
                    if !is_valid_domain(domains) || !is_safe_cosmetic_selector(selector) {
                        return None;
                    }
                    cosmetic
                        .domain_allow
                        .entry(domains.to_string())
                        .or_default()
                        .push(selector.to_string());
                }
                CosmeticLine::Extended => return None,
            }
        } else {
            return None;
        }
    }
    Some(DomainRules {
        blocked: CompactDomainSet::from_sorted_iter(blocked),
        third_party: CompactDomainSet::from_sorted_iter(third_party),
        allowed: CompactDomainSet::from_sorted_iter(allowed),
        cosmetic,
    })
}

fn write_domain_cache(
    directory: &Path,
    cache: &Path,
    header: &str,
    rules: &DomainRules,
) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let seq = CACHE_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let temp = cache.with_extension(format!("{}.{}.tmp", std::process::id(), seq));
    let mut output = std::io::BufWriter::new(std::fs::File::create_new(&temp)?);
    let result = (|| {
        output.write_all(header.as_bytes())?;
        for i in 0..rules.blocked.len() {
            output.write_all(b"||")?;
            output.write_all(rules.blocked.get(i))?;
            output.write_all(b"^\n")?;
        }
        for i in 0..rules.third_party.len() {
            output.write_all(b"||")?;
            output.write_all(rules.third_party.get(i))?;
            output.write_all(b"^$third-party\n")?;
        }
        for i in 0..rules.allowed.len() {
            output.write_all(b"@@||")?;
            output.write_all(rules.allowed.get(i))?;
            output.write_all(b"^\n")?;
        }
        for sel in &rules.cosmetic.generic {
            output.write_all(b"##")?;
            output.write_all(sel.as_bytes())?;
            output.write_all(b"\n")?;
        }
        for (domain, sels) in &rules.cosmetic.domain_hide {
            for sel in sels {
                output.write_all(domain.as_bytes())?;
                output.write_all(b"##")?;
                output.write_all(sel.as_bytes())?;
                output.write_all(b"\n")?;
            }
        }
        for (domain, sels) in &rules.cosmetic.domain_allow {
            for sel in sels {
                output.write_all(domain.as_bytes())?;
                output.write_all(b"#@#")?;
                output.write_all(sel.as_bytes())?;
                output.write_all(b"\n")?;
            }
        }
        output.flush()?;
        drop(output);
        std::fs::rename(&temp, cache)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

fn is_windows_device_name(segment: &str) -> bool {
    let trimmed = segment.trim_end_matches([' ', '.']);
    let stem = trimmed.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_relative_path(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() || raw.contains('\0') {
        return Err("path cannot be empty or contain NUL bytes");
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err("absolute and UNC paths are not allowed");
    }
    if raw.contains(':') {
        return Err("drive prefixes and colons are not allowed in relative paths");
    }
    for component in Path::new(raw).components() {
        if matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::ParentDir
        ) {
            return Err("path traversal and absolute paths are not allowed");
        }
    }
    for segment in raw.split(['/', '\\']) {
        if segment == ".." {
            return Err("path traversal (`..`) is not allowed");
        }
        if is_windows_device_name(segment) {
            return Err("Windows reserved device names are not allowed");
        }
    }
    Ok(())
}

fn resolve(
    canonical_root: &Path,
    parent: &Path,
    file: &FileDecl,
) -> Result<PathBuf, Vec<LangDiagnostic>> {
    if let Err(reason) = validate_relative_path(&file.path) {
        return Err(diagnostic(file, format!("invalid path `{}`: {reason}", file.path)));
    }
    let base = parent.parent().unwrap_or(canonical_root);
    let joined = base.join(&file.path);
    let canonical = joined
        .canonicalize()
        .map_err(|error| diagnostic(file, format!("{}: {error}", joined.display())))?;
    if !canonical.starts_with(canonical_root) || canonical == canonical_root {
        return Err(diagnostic(
            file,
            format!("path `{}` escapes config directory", file.path),
        ));
    }
    Ok(canonical)
}

fn read_bounded(path: &Path, max_bytes: u64) -> io::Result<String> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    String::from_utf8(buf).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn read(path: &Path, file: &FileDecl, max_bytes: u64) -> Result<String, Vec<LangDiagnostic>> {
    read_bounded(path, max_bytes)
        .map_err(|error| diagnostic(file, format!("{}: {error}", path.display())))
}

fn diagnostic(file: &FileDecl, message: String) -> Vec<LangDiagnostic> {
    vec![LangDiagnostic {
        line: file.span.line,
        col: file.span.col,
        message,
    }]
}

#[test]
fn builtin_selectors_keep_the_youtube_skip_button() {
    // "Skip ad" lives inside .video-ads.ytp-ad-module.
    let css = CosmeticRules::default().css_for_host("www.youtube.com", true).unwrap();
    assert!(!css.contains(".video-ads") && !css.contains(".ytp-ad-module"));
}

#[test]
fn unknown_pseudo_classes_do_not_reach_the_shared_rule() {
    for good in [".ad", "a[href^=\"https://ads\"]", "div:not(.x):nth-child(2n+1)::before", "#x > .y:is(a, b)"] {
        assert!(is_safe_cosmetic_selector(good), "{good}");
    }
    for &builtin in BUILTIN_COSMETIC_SELECTORS {
        assert!(is_safe_cosmetic_selector(builtin), "builtin {builtin}");
    }
    for bad in [
        ".a:has(> .ad)",
        ".a:matches-path(/x)",
        "p:others()",
        ".a:nth-ancestor(2)",
        "b:min-text-length(3)",
        ".a:has-text(x)",
        "@import url(\"https://evil.test/x.css\")",
        "@charset \"utf-8\"",
        ".ad; body { display: none }",
        ".ad /* comment",
        ".ad */",
        "div^foo",
        "a[href^foo]",
        ", .ad",
        ".ad,",
        ".a, , .b",
        ".a,, .b",
        "div:::before",
        "div:",
        "div::",
        "div:is()",
        "div:is(a, )",
    ] {
        assert!(!is_safe_cosmetic_selector(bad), "{bad}");
    }
}

#[test]
fn rejects_unsafe_module_paths_and_enforces_cache_and_size_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("wooble.wbl");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.wbl"), "let leaked = 1\n").unwrap();

    for bad in [
        "../secret.wbl",
        "packs/../secret.wbl",
        "/etc/passwd",
        "\\Windows\\win.ini",
        "\\\\server\\share\\evil.wbl",
        "//server/share/evil.wbl",
        "\\\\.\\pipe\\wooble",
        "C:\\Windows\\win.ini",
        "C:secret.wbl",
        "packs/a.wbl:stream",
        "CON",
        "NUL",
        "PRN",
        "AUX",
        "COM1",
        "LPT9",
        "packs/nul.wbl",
        "COM0.txt ",
        "LPT3.",
        "",
    ] {
        let src = format!("import \"{}\"", bad.replace('\\', "\\\\"));
        assert!(load(&src, &root).is_err(), "expected rejection for path `{bad}`");
    }

    // Confine .wooble-cache inside root_dir even for blocklists in subdirectories.
    let sub = dir.path().join("lists");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("ads.txt"), "||ad.sub.example^\n").unwrap();
    let (_, rules) = load("blocklist \"lists/ads.txt\"", &root).unwrap();
    assert!(rules.blocks("ad.sub.example", true));
    assert!(dir.path().join(".wooble-cache").exists());
    assert!(!sub.join(".wooble-cache").exists());

    // Enforce MAX_MODULE_BYTES cap.
    let huge = dir.path().join("huge.wbl");
    std::fs::write(&huge, " ".repeat((MAX_MODULE_BYTES as usize) + 16)).unwrap();
    assert!(load("import \"huge.wbl\"", &root).is_err());

    // Symlink escaping root_dir must be rejected when symlink creation is allowed.
    let link_path = dir.path().join("escape.wbl");
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(outside.path().join("secret.wbl"), &link_path);
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(outside.path().join("secret.wbl"), &link_path);
    if link_res.is_ok() {
        assert!(load("import \"escape.wbl\"", &root).is_err());
    }
}

#[test]
fn caps_total_imports_and_deduplicates_diamond_dag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("wooble.wbl");
    std::fs::write(dir.path().join("common.wbl"), "bind \"Ctrl+1\" => tabs.new()\n").unwrap();
    std::fs::write(dir.path().join("a.wbl"), "import \"common.wbl\"\n").unwrap();
    std::fs::write(dir.path().join("b.wbl"), "import \"common.wbl\"\n").unwrap();

    let (program, _) = load("import \"a.wbl\"\nimport \"b.wbl\"\n", &root).unwrap();
    // common.wbl is expanded only once despite being imported via both branches.
    assert_eq!(program.items.len(), 1);

    // Exceeding MAX_TOTAL_IMPORTS is rejected.
    let mut spam = String::new();
    for _ in 0..=MAX_TOTAL_IMPORTS {
        spam.push_str("import \"common.wbl\"\n");
    }
    assert!(load(&spam, &root).is_err());
}

#[test]
fn blocklist_parser_handles_extended_rules_ordering_negations_and_hosts() {
    let list = concat!(
        "example.com#?#div:has-text(Promo)\n",
        "news.org#$#.ad { opacity: 0; }\n",
        "video.org#@?#.keep\n",
        "shop.org#@$#.keep { display: block; }\n",
        "tube.org#%#//scriptlet('abort')\n",
        "site.org#@%#//scriptlet('abort')\n",
        "other.org#@$?#.keep\n",
        "attr.example##a[data=\"#@#\"]\n",
        "exc.example#@#a[data=\"##\"]\n",
        "~exempt.example##.neg-banner\n",
        "~keephidden.example#@#.neg-banner\n",
        "0.0.0.0 first.ad.test second.ad.test # inline comment\n",
        "0.0.0.0\n",
        "||1.2.3.4^\n",
    );
    let mut builder = DomainRulesBuilder::default();
    builder.add(list);
    let rules = builder.finish();

    // Extended cosmetic/scriptlet rules must NEVER network-block their domains.
    for safe in [
        "example.com",
        "news.org",
        "video.org",
        "shop.org",
        "tube.org",
        "site.org",
        "other.org",
        "1.2.3.4",
        "0.0.0.0",
    ] {
        assert!(!rules.blocks(safe, true), "{safe} must not be network-blocked");
    }

    // Multi-host hosts-file line blocks all listed domains.
    assert!(rules.blocks("first.ad.test", true));
    assert!(rules.blocks("second.ad.test", true));

    // `##` before `#@#` in attribute selector is parsed as Hide, not Exception.
    let attr_css = rules.cosmetic.css_for_host("attr.example", false).unwrap();
    assert!(attr_css.contains("a[data=\"#@#\"]"));

    // `~exempt.example##.neg-banner` hides `.neg-banner` globally except on `exempt.example`.
    let other_css = rules.cosmetic.css_for_host("random.test", false).unwrap();
    assert!(other_css.contains(".neg-banner"));
    assert!(rules.cosmetic.css_for_host("exempt.example", false).is_none());

    // `~keephidden.example#@#.neg-banner` must NOT allowlist `keephidden.example`.
    let keep_css = rules.cosmetic.css_for_host("keephidden.example", false).unwrap();
    assert!(keep_css.contains(".neg-banner"));

    // Case-insensitive localhost check.
    assert!(rules.cosmetic.css_for_host("LOCALHOST", true).is_none());
    assert!(rules.cosmetic.css_for_host("LocalHost.", true).is_none());
}

#[test]
fn parse_sorted_cache_rejects_corrupt_or_unsafe_entries() {
    assert!(parse_sorted_cache("||ad.example^\n##.ad\n").is_some());
    // Unsafe selector in cache is rejected.
    assert!(parse_sorted_cache("##@import url(x)\n").is_none());
    assert!(parse_sorted_cache("example.com##.ad; body{}\n").is_none());
    assert!(parse_sorted_cache("example.com#@#.ad /* bad\n").is_none());
    // Unrecognized/malformed line invalidates the cache.
    assert!(parse_sorted_cache("||ad.example^\ngarbage line\n").is_none());
    assert!(parse_sorted_cache("||ad.example^\n\n").is_none());
    // Exceeding MAX_GENERIC_COSMETIC_SELECTORS invalidates the cache.
    let mut too_many = String::new();
    for i in 0..=MAX_GENERIC_COSMETIC_SELECTORS {
        too_many.push_str(&format!("##.ad-{i}\n"));
    }
    assert!(parse_sorted_cache(&too_many).is_none());
}
