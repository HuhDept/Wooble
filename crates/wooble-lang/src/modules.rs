use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};

use wooble_types::LangDiagnostic;

use crate::ast::{FileDecl, Item, Program};
use crate::parser;

/// Maximum generic cosmetic selectors retained per list so Stylo CSS matching stays fast.
const MAX_GENERIC_COSMETIC_SELECTORS: usize = 320;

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
    pub(super) fn css_for_host(&self, host: &str, include_builtins: bool) -> Option<String> {
        let host = host.trim().trim_end_matches('.');
        if host.is_empty() || host == "localhost" || host == "127.0.0.1" {
            return None;
        }
        let lower = host.to_ascii_lowercase();
        let suffixes: Vec<&str> = std::iter::successors(Some(lower.as_str()), |h| {
            h.split_once('.').map(|(_, parent)| parent)
        })
        .collect();

        let mut excluded: HashSet<&str> = HashSet::new();
        for suffix in &suffixes {
            if let Some(allowed) = self.domain_allow.get(*suffix) {
                for sel in allowed {
                    excluded.insert(sel.as_str());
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
        for sel in &self.generic {
            let s = sel.as_str();
            if !excluded.contains(s) && seen.insert(s) {
                selectors.push(s);
            }
        }
        for suffix in &suffixes {
            if let Some(specific) = self.domain_hide.get(*suffix) {
                for sel in specific {
                    let s = sel.as_str();
                    if !excluded.contains(s) && seen.insert(s) {
                        selectors.push(s);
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

    pub(super) fn cosmetic_css(&self, host: &str, include_builtins: bool) -> Option<String> {
        self.cosmetic.css_for_host(host, include_builtins)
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

impl DomainRulesBuilder {
    fn add(&mut self, source: &str) {
        for line in source.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
                continue;
            }
            // Cosmetic exception rule: `domain.com#@#selector`
            if let Some((domains_part, selector)) = line.split_once("#@#") {
                if is_safe_cosmetic_selector(selector) {
                    let sel = selector.trim();
                    for raw_domain in domains_part.split(',') {
                        let d = raw_domain.trim().trim_start_matches('~');
                        if is_valid_domain(d) {
                            self.domain_allow
                                .entry(d.to_ascii_lowercase())
                                .or_default()
                                .insert(sel.to_string());
                        }
                    }
                }
                continue;
            }
            // Cosmetic hiding rule: `##selector` or `domain.com,other.org##selector`
            if let Some((domains_part, selector)) = line.split_once("##") {
                if is_safe_cosmetic_selector(selector) {
                    let sel = selector.trim();
                    if domains_part.is_empty() {
                        if self.generic_cosmetic.len() < MAX_GENERIC_COSMETIC_SELECTORS
                            && is_fast_generic_selector(sel)
                        {
                            self.generic_cosmetic.insert(sel.to_string());
                        }
                    } else {
                        for raw_domain in domains_part.split(',') {
                            let d = raw_domain.trim();
                            if let Some(negated) = d.strip_prefix('~') {
                                if is_valid_domain(negated) {
                                    self.domain_allow
                                        .entry(negated.to_ascii_lowercase())
                                        .or_default()
                                        .insert(sel.to_string());
                                }
                            } else if is_valid_domain(d) {
                                self.domain_hide
                                    .entry(d.to_ascii_lowercase())
                                    .or_default()
                                    .insert(sel.to_string());
                            }
                        }
                    }
                }
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            let (set, domain) = match line {
                l if l.starts_with("@@||") => (&mut self.allowed, extract_abp_domain(&l[4..])),
                l if l.starts_with("||") => match l[2..].split_once("^$") {
                    Some((domain, "third-party" | "3p")) => (&mut self.third_party, Some(domain)),
                    _ => (&mut self.blocked, extract_abp_domain(&l[2..])),
                },
                l => {
                    let mut words = l.split('#').next().unwrap_or("").split_whitespace();
                    let first = words.next().unwrap_or("");
                    let domain = if first.parse::<std::net::IpAddr>().is_ok() {
                        words.next()
                    } else {
                        Some(first)
                    };
                    (&mut self.blocked, domain)
                }
            };
            if let Some(domain) = domain
                && is_valid_domain(domain)
            {
                set.insert(domain.to_ascii_lowercase());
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
/// `:xpath`, `{...}`) is safely ignored and cannot break the injected `UserStyleSheet`.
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
    if s.contains(['{', '}', '\n', '\r', '\\']) || s.contains("+js(") {
        return false;
    }
    // Reject unbalanced brackets/parens/quotes.
    let mut parens = 0i32;
    let mut brackets = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    for (at, ch) in s.char_indices() {
        match ch {
            ':' if !in_single && !in_double && brackets == 0 => {
                let rest = s[at..].trim_start_matches(':');
                let end = rest.find(|c: char| c != '-' && !c.is_alphanumeric()).unwrap_or(rest.len());
                if !PSEUDO.contains(&rest[..end].to_ascii_lowercase().as_str()) {
                    return false;
                }
            }
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '(' if !in_single && !in_double => parens += 1,
            ')' if !in_single && !in_double => {
                parens -= 1;
                if parens < 0 {
                    return false;
                }
            }
            '[' if !in_single && !in_double => brackets += 1,
            ']' if !in_single && !in_double => {
                brackets -= 1;
                if brackets < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    !in_single && !in_double && parens == 0 && brackets == 0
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
    domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-'))
}

pub(super) fn load(
    source: &str,
    path: &Path,
) -> Result<(Program, DomainRules), Vec<LangDiagnostic>> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut items = Vec::new();
    let mut rules = DomainRules::default();
    expand(source, &mut vec![path], &mut items, &mut rules)?;
    Ok((Program { items }, rules))
}

/// Load and merge external managed filter list files (e.g. downloaded EasyList / EasyPrivacy)
/// utilizing the same `.wooble-cache` accelerator.
pub(super) fn load_managed_files(paths: &[PathBuf]) -> DomainRules {
    let mut merged = DomainRules::default();
    for path in paths {
        if let Ok(text) = std::fs::read_to_string(path) {
            let compiled = load_domain_cache(path, &text);
            merged.merge_from(compiled);
        }
    }
    merged
}

fn expand(
    source: &str,
    stack: &mut Vec<PathBuf>,
    items: &mut Vec<Item>,
    rules: &mut DomainRules,
) -> Result<(), Vec<LangDiagnostic>> {
    let path = stack.last().expect("module stack has a root").clone();
    let program = parser::parse(source).map_err(|mut diagnostics| {
        if stack.len() > 1 {
            for diagnostic in &mut diagnostics {
                diagnostic.message = format!("{}: {}", path.display(), diagnostic.message);
            }
        }
        diagnostics
    })?;
    for item in program.items {
        match item {
            Item::Import(file) => {
                let module = resolve(&path, &file)?;
                if stack.contains(&module) || stack.len() >= 32 {
                    return Err(diagnostic(
                        &file,
                        format!("cyclic or too deeply nested import {}", module.display()),
                    ));
                }
                let source = read(&module, &file)?;
                stack.push(module);
                expand(&source, stack, items, rules)?;
                stack.pop();
            }
            Item::Blocklist(file) => {
                let list = resolve(&path, &file)?;
                let text = read(&list, &file)?;
                let compiled = load_domain_cache(&list, &text);
                rules.merge_from(compiled);
            }
            item => items.push(item),
        }
    }
    Ok(())
}

fn load_domain_cache(path: &Path, text: &str) -> DomainRules {
    let Some(directory) = path.parent().map(|parent| parent.join(".wooble-cache")) else {
        let mut builder = DomainRulesBuilder::default();
        builder.add(text);
        return builder.finish();
    };
    let mut id = DefaultHasher::new();
    path.hash(&mut id);
    let cache = directory.join(format!("{:016x}.domains", id.finish()));
    let mut digest = DefaultHasher::new();
    text.hash(&mut digest);
    let header = format!("wooble-domains-4 {:016x}\n", digest.finish());
    if let Ok(contents) = std::fs::read_to_string(&cache)
        && let Some(compiled) = contents.strip_prefix(&header)
        && let Some(rules) = parse_sorted_cache(compiled)
    {
        return rules;
    }
    let mut builder = DomainRulesBuilder::default();
    builder.add(text);
    let rules = builder.finish();
    let _ = write_domain_cache(&directory, &cache, &header, &rules);
    rules
}

fn parse_sorted_cache(body: &str) -> Option<DomainRules> {
    let mut blocked = Vec::new();
    let mut third_party = Vec::new();
    let mut allowed = Vec::new();
    let mut cosmetic = CosmeticRules::default();
    for line in body.lines() {
        if let Some(domain) = line.strip_prefix("@@||").and_then(|s| s.strip_suffix('^')) {
            if let Some(&prev) = allowed.last()
                && prev >= domain
            {
                return None;
            }
            allowed.push(domain);
        } else if let Some(domain) = line.strip_prefix("||").and_then(|s| s.strip_suffix('^')) {
            if let Some(&prev) = blocked.last()
                && prev >= domain
            {
                return None;
            }
            blocked.push(domain);
        } else if let Some(domain) = line
            .strip_prefix("||")
            .and_then(|s| s.strip_suffix("^$third-party"))
        {
            if let Some(&prev) = third_party.last()
                && prev >= domain
            {
                return None;
            }
            third_party.push(domain);
        } else if let Some(sel) = line.strip_prefix("##") {
            cosmetic.generic.push(sel.to_string());
        } else if let Some((domain, sel)) = line.split_once("#@#") {
            cosmetic
                .domain_allow
                .entry(domain.to_string())
                .or_default()
                .push(sel.to_string());
        } else if let Some((domain, sel)) = line.split_once("##") {
            cosmetic
                .domain_hide
                .entry(domain.to_string())
                .or_default()
                .push(sel.to_string());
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
    let temp = cache.with_extension(format!("{}.tmp", std::process::id()));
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

fn resolve(parent: &Path, file: &FileDecl) -> Result<PathBuf, Vec<LangDiagnostic>> {
    let path = parent
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(&file.path);
    path.canonicalize()
        .map_err(|error| diagnostic(file, format!("{}: {error}", path.display())))
}

fn read(path: &Path, file: &FileDecl) -> Result<String, Vec<LangDiagnostic>> {
    std::fs::read_to_string(path)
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
    for bad in [".a:has(> .ad)", ".a:matches-path(/x)", "p:others()", ".a:nth-ancestor(2)", "b:min-text-length(3)", ".a:has-text(x)"] {
        assert!(!is_safe_cosmetic_selector(bad), "{bad}");
    }
}
