//! The model catalog (decision 0166): the models a kind's picker offers for an account. The declared `model.choices` come
//! first, then the models the kind's vendor CLI lists for that account and the declaration does not name. A listing is
//! cached per (kind, account) for a while, and a failed listing is remembered for a shorter time.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use massorca_core_store::now_ms;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    AccountState, AgentKind, AgentModel, AgentModels, KindModelChoice, ModelListingError,
    ModelListingFailure, ModelSource, ModelVariant,
};
use serde::{Deserialize, Serialize};

use crate::account_check::account_strip_names;
use crate::accounts::repair_state;
use crate::antigravity_usage::latch::write_atomically;
use crate::catalog::Catalog;
use crate::credentials;
use crate::kind::{
    DiscoverDecl, KindDecl, ListingFormat, ModelChoiceDecl, VariantPlannerDecl, valid_option_value,
};
use crate::paths::model_listing_file;
use crate::process_tree;
use crate::resolve::{resolve, resolve_first};
use crate::sessions::{AgentError, Agents, Change};

mod app_server;
mod pi_table;

/// The most output a listing may print that is read; a longer one is cut off.
const LISTING_OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
/// How long the output is waited for once the listing's process tree is stopped.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);
/// How often a running listing is checked against its deadline.
const POLL: Duration = Duration::from_millis(20);

/// How long a vendor CLI may take to list its models before the listing is stopped.
pub const LISTING_TIMEOUT: Duration = Duration::from_secs(15);
/// The environment variable that replaces [`LISTING_TIMEOUT`], in whole milliseconds, for tests.
pub const LISTING_TIMEOUT_ENV: &str = "MASSORCA_MODEL_LISTING_TIMEOUT_MS";
/// How long an on-demand listing (a `pi-table` one) may run before it is stopped. Its program may provision the agent home
/// before it prints its table, which can take about a minute (decision 0166, amendment).
pub const ON_DEMAND_LISTING_TIMEOUT: Duration = Duration::from_secs(120);
/// The environment variable that replaces [`ON_DEMAND_LISTING_TIMEOUT`], in whole milliseconds, for tests.
pub const ON_DEMAND_LISTING_TIMEOUT_ENV: &str = "MASSORCA_MODEL_ON_DEMAND_TIMEOUT_MS";
/// How long a fetched listing is served from the cache before the vendor CLI is asked again.
pub const LISTING_FRESH_MS: u64 = 10 * 60 * 1000;
/// How long a failed listing is served from the cache, so a burst of requests does not start the vendor CLI each time.
pub const FAILURE_FRESH_MS: u64 = 30 * 1000;
/// The most listings kept; the one fetched least recently goes first.
pub const MAX_LISTINGS: usize = 256;
/// The most characters kept from a listed label.
const MAX_LABEL_CHARS: usize = 120;
/// The most effort levels one listed model may name; the rest are dropped.
const MAX_LISTED_EFFORTS: usize = 16;

/// One model a listing named, before it is merged with the declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub id: String,
    pub label: String,
    /// The effort levels the listing gives the model: `Some(empty)` when it takes none, `None` when it names none.
    pub efforts: Option<Vec<String>>,
    /// The model the vendor says the id runs now, such as `claude-opus-5-5` for the alias `opus`; `None` when the listing
    /// names none (decision 0166, amendment).
    pub resolved: Option<String>,
    /// Whether the listing's levels and label replace the declared choice's for the same id (decision 0166, amendment). The
    /// app-server names each model's levels and label, so its rows do; a Claude or agy row leaves the declaration as it is.
    pub replaces_declared: bool,
    /// The variants the listing groups under this row's name (`group_variants`); empty for an ungrouped row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<ModelVariant>,
    /// The effort level a picker preselects for the model: the vendor's first listed level, kept although `efforts` is sorted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// Reads a listing's output in its format. Only models whose id is a valid option value are kept, once each; anything
/// else in the output is skipped.
pub fn parse_listing(format: ListingFormat, stdout: &str) -> Vec<Listed> {
    let rows = match format {
        ListingFormat::Lines => lines_rows(stdout),
        ListingFormat::ClaudeControl => claude_control_rows(stdout),
        ListingFormat::CodexAppServer => app_server::codex_app_server_rows(stdout),
        ListingFormat::PiTable => pi_table::pi_table_rows(stdout).unwrap_or_default(),
    };
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter(|row| seen.insert(row.id.clone()))
        .collect()
}

/// One row per `id<TAB>label` line. The header line is not a model.
fn lines_rows(stdout: &str) -> Vec<Listed> {
    stdout
        .lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            let id = id.trim();
            if matches!(id.to_ascii_lowercase().as_str(), "id" | "model") || !valid_option_value(id)
            {
                return None;
            }
            Some(Listed {
                default_effort: None,
                variants: Vec::new(),
                id: id.to_owned(),
                label: clean_label(label, id),
                efforts: None,
                resolved: None,
                replaces_declared: false,
            })
        })
        .collect()
}

/// The rows of the first stream-json `control_response` that answers `success` with a non-empty `models` list.
fn claude_control_rows(stdout: &str) -> Vec<Listed> {
    for line in stdout.lines().map(str::trim) {
        if !line.starts_with('{') || !line.contains("control_response") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if parsed["type"] != "control_response" || parsed["response"]["subtype"] != "success" {
            continue;
        }
        let Some(models) = parsed["response"]["response"]["models"].as_array() else {
            continue;
        };
        let rows: Vec<Listed> = models.iter().filter_map(claude_row).collect();
        if !rows.is_empty() {
            return rows;
        }
    }
    Vec::new()
}

/// One picker row of a Claude listing. The `default` row mirrors whichever model is current, and a disabled row cannot be
/// started, so neither is listed. A model that takes effort names its levels, or none when it names none.
fn claude_row(entry: &serde_json::Value) -> Option<Listed> {
    let id = entry["value"].as_str()?.trim();
    if id == "default" || entry["disabled"] == true || !valid_option_value(id) {
        return None;
    }
    let efforts = if entry["supportsEffort"] == true {
        entry["supportedEffortLevels"].as_array().map(|levels| {
            levels
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|level| valid_option_value(level))
                .take(MAX_LISTED_EFFORTS)
                .map(str::to_owned)
                .collect()
        })
    } else {
        Some(Vec::new())
    };
    let resolved = entry["resolvedModel"]
        .as_str()
        .map(str::trim)
        .filter(|resolved| !resolved.is_empty());
    if let Some(shape) = resolved.filter(|resolved| versioned_label(resolved).is_none()) {
        tracing::debug!(
            alias = id,
            resolved_model = shape,
            "a listed model's resolved id reads as no version; its display name or the declared label stands"
        );
    }
    Some(Listed {
        default_effort: None,
        variants: Vec::new(),
        id: id.to_owned(),
        label: clean_label(entry["displayName"].as_str().unwrap_or(""), id),
        efforts,
        resolved: resolved.map(str::to_owned),
        replaces_declared: false,
    })
}

/// The label kept from a listing: its printable text, written in one form (`GPT-6.2-Sol` reads `GPT-6.2 Sol`), shortened to
/// [`MAX_LABEL_CHARS`]. The id stands in for an empty one.
fn clean_label(label: &str, id: &str) -> String {
    let printable = printable_text(label);
    let kept: String = normalise_label(printable.trim())
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect();
    if kept.is_empty() { id.to_owned() } else { kept }
}

/// The text of `label` without its control characters, its ANSI escape sequences (`ESC [`, parameter bytes and a final
/// byte) and its bidirectional embeddings, overrides and isolates, which could reorder what a picker shows.
fn printable_text(label: &str) -> String {
    let mut text = String::with_capacity(label.len());
    let mut characters = label.chars();
    while let Some(character) = characters.next() {
        if character == '\u{1b}' {
            if characters.as_str().starts_with('[') {
                characters.next();
                // The final byte of a control sequence is one of `@` to `~`.
                characters
                    .by_ref()
                    .find(|next| ('\u{40}'..='\u{7e}').contains(next));
            }
        } else if !character.is_control() && !is_bidi_control(character) {
            text.push(character);
        }
    }
    text
}

/// Whether `character` is a left-to-right or right-to-left mark, or a bidirectional embedding, override or isolate.
fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// The text with a hyphen between a version's digits and its family word written as a space, so `GPT-6.2-Sol` reads
/// `GPT-6.2 Sol`, as `GPT-6.1 Terra` already does.
fn normalise_label(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    characters
        .iter()
        .enumerate()
        .map(|(index, &character)| {
            let after_digit = index > 0 && characters[index - 1].is_ascii_digit();
            let before_word = characters
                .get(index + 1)
                .is_some_and(char::is_ascii_alphabetic);
            if character == '-' && after_digit && before_word {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// The label a resolved model id reads as (decision 0166, amendment): the family word title-cased, then the version
/// digits joined by dots, so `claude-opus-5-5` reads as `Opus 5.5`. The id must be `<vendor>-<family>-<n>[-<n>...]`,
/// with alphabetic vendor and family words and version numbers of one to three digits; a trailing eight-digit release
/// date and a bracketed variant such as `[1m]` are not part of the version. Any other shape reads as nothing, so the
/// declared label stands. No table names a version: the vendor's own answer is the only source.
pub fn versioned_label(resolved: &str) -> Option<String> {
    let base = match resolved.split_once('[') {
        Some((base, variant)) if variant.ends_with(']') => base,
        Some(_) => return None,
        None => resolved,
    };
    let mut parts: Vec<&str> = base.split('-').collect();
    if parts.len() > 3
        && parts
            .last()
            .is_some_and(|last| last.len() == 8 && last.bytes().all(|byte| byte.is_ascii_digit()))
    {
        parts.pop();
    }
    let [vendor, family, version @ ..] = parts.as_slice() else {
        return None;
    };
    let word = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphabetic());
    let number = |text: &&str| {
        (1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !word(vendor) || !word(family) || version.is_empty() || !version.iter().all(number) {
        return None;
    }
    let lower = family.to_ascii_lowercase();
    let mut chars = lower.chars();
    let first = chars.next()?.to_ascii_uppercase();
    Some(format!("{first}{} {}", chars.as_str(), version.join(".")))
}

/// The label a declared choice shows. A listing that replaces the declaration for its id gives its own label (decision 0166,
/// amendment). Otherwise: the versioned label of the model the listing resolves its id to; else the listing row's own label
/// when it reads as the declared family and a version; else the declared label.
fn declared_label(id: &str, label: &str, listed: &[Listed]) -> String {
    let Some(item) = listed.iter().find(|item| item.id == id) else {
        // The listing names no row for the alias itself, only its family's versions: the newest of them reads as the alias.
        return newest_of_family(id, listed).unwrap_or_else(|| label.to_owned());
    };
    if item.replaces_declared {
        return item.label.clone();
    }
    item.resolved
        .as_deref()
        .and_then(versioned_label)
        .or_else(|| display_version(label, &item.label))
        .unwrap_or_else(|| label.to_owned())
}

/// The versioned label of the newest listed model of `family`, such as `Fable 5.2` for the alias `fable` when the listing
/// names `claude-fable-5-2` and `claude-fable-5-1`. Only a stable id of the form `<vendor>-<family>-<numbers>` counts (see
/// [`versioned_label`]), so a preview or dated id never names the alias.
fn newest_of_family(family: &str, listed: &[Listed]) -> Option<String> {
    listed
        .iter()
        .filter_map(|item| {
            let mut words = item.id.split('-');
            let (_vendor, word) = (words.next()?, words.next()?);
            if word != family {
                return None;
            }
            let version = words
                .map(str::parse::<u32>)
                .collect::<Result<Vec<u32>, _>>()
                .ok()?;
            versioned_label(&item.id).map(|label| (version, label))
        })
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, label)| label)
}

/// The levels a declared model offers (decision 0166, amendment). A listing that replaces the declaration for the model
/// names levels, and a start accepts only the declared ones, so only the named levels the declaration accepts for the model
/// are offered; a listing that names none leaves the declared levels as they are.
fn offered_levels(id: &str, declared: Option<&[String]>, listed: &[Listed]) -> Option<Vec<String>> {
    let named = listed
        .iter()
        .find(|item| item.id == id && item.replaces_declared)
        .and_then(|item| item.efforts.as_ref());
    match named {
        Some(levels) => Some(
            levels
                .iter()
                .filter(|level| declared.is_none_or(|accepted| accepted.contains(*level)))
                .cloned()
                .collect(),
        ),
        None => declared.map(<[String]>::to_vec),
    }
}

/// The listing row's own label when it is the declared family word and a plain dotted version, such as `Fable 5.2` for
/// `Fable`. Any other label, such as `Default (recommended)`, `Opus 5.5` or `Fable 5.2 (legacy)`, is not a version of it.
fn display_version(family: &str, display: &str) -> Option<String> {
    let (word, version) = display.split_once(' ')?;
    let number = |text: &str| {
        (1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    (word.eq_ignore_ascii_case(family) && version.split('.').all(number))
        .then(|| display.to_owned())
}

/// Gives `agent.kinds`' model choices the labels a listing gives them, and the levels `offered_levels` gives them
/// (decision 0166, amendment). Nothing else changes.
pub fn version_choices(choices: &mut [KindModelChoice], listed: &[Listed]) {
    for choice in choices {
        choice.label = declared_label(&choice.id, &choice.label, listed);
        choice.efforts = offered_levels(&choice.id, choice.efforts.as_deref(), listed);
    }
}

/// The family a declared id names: the id itself when it is one word (`opus`), else its last word after the vendor (`sol`
/// in `gpt-6.2-sol`). An id with no such word, such as `gpt-5.5`, names no family.
fn declared_family(id: &str) -> Option<&str> {
    let tokens: Vec<&str> = id.split('-').collect();
    if let [word] = tokens.as_slice() {
        return is_word(word).then_some(*word);
    }
    tokens
        .iter()
        .skip(1)
        .rev()
        .copied()
        .find(|token| is_word(token))
}

/// Whether `text` is one word of letters.
fn is_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// Whether a model id names `family` among its words, stable or not.
fn names_family(id: &str, family: &str) -> bool {
    id.split('-').any(|token| token == family)
}

/// How a model id ranks among the models of its family (decision 0166, amendment). A stable id ranks above a preview or a
/// dated one. An alias such as `opus`, which names the family's current model, ranks above any versioned id. Then the higher
/// version ranks first.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    stable: bool,
    current: bool,
    version: Vec<u64>,
}

/// The rank of `id`. A stable id is `<vendor>-<version>-<family>` (`gpt-6.2-sol`), `<vendor>-<family>-<numbers>`
/// (`claude-opus-5-5`) or one word (`opus`). Any other shape, such as a preview or a dated id, is unstable.
fn rank(id: &str) -> Rank {
    let tokens: Vec<&str> = id.split('-').collect();
    let stable = match tokens.as_slice() {
        [word] if is_word(word) => Some(Rank {
            stable: true,
            current: true,
            version: Vec::new(),
        }),
        [vendor, version, family] if is_word(vendor) && is_word(family) => dotted_numbers(version)
            .map(|version| Rank {
                stable: true,
                current: false,
                version,
            }),
        [vendor, family, numbers @ ..]
            if !numbers.is_empty() && is_word(vendor) && is_word(family) =>
        {
            numbers
                .iter()
                .map(|part| single_number(part))
                .collect::<Option<Vec<u64>>>()
                .map(|version| Rank {
                    stable: true,
                    current: false,
                    version,
                })
        }
        _ => None,
    };
    stable.unwrap_or(Rank {
        stable: false,
        current: false,
        version: Vec::new(),
    })
}

/// The numbers of a dotted version such as `6.2`, each of one to three digits.
fn dotted_numbers(text: &str) -> Option<Vec<u64>> {
    text.split('.').map(single_number).collect()
}

/// One number of one to three digits.
fn single_number(text: &str) -> Option<u64> {
    ((1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The indices of the featured rows, in order: for each family the declaration names, in its first declared order, the row
/// of that family that ranks highest (decision 0166, amendment). A row is featured once, for the first family it is the
/// best of.
fn featured_rows(models: &[AgentModel], declared: &[ModelChoiceDecl]) -> Vec<usize> {
    let mut families: Vec<&str> = Vec::new();
    for choice in declared {
        if let Some(family) = declared_family(&choice.id)
            && !families.contains(&family)
        {
            families.push(family);
        }
    }
    let mut featured: Vec<usize> = Vec::new();
    for family in families {
        let best = models
            .iter()
            .enumerate()
            .filter(|(_, model)| names_family(&model.id, family))
            .min_by_key(|(index, model)| (std::cmp::Reverse(rank(&model.id)), *index))
            .map(|(index, _)| index);
        if let Some(index) = best
            && !featured.contains(&index)
        {
            featured.push(index);
        }
    }
    featured
}

/// The declared models and the listed ones the declaration does not name, the featured rows first (decision 0166,
/// amendment), then the rest in order. A declared model keeps its default. Its label is the listing's where a listing that
/// replaces the declaration names its id, and otherwise the declaration's, with the label a versioned id gives; its levels
/// are those `offered_levels` gives (decision 0166, amendment). A listed model is never the default and keeps the vendor's
/// own label. The rows whose id starts with `featured_prefix` (the vendor's own models) are featured too, in order.
pub fn merge(
    declared: &[ModelChoiceDecl],
    listed: &[Listed],
    featured_prefix: Option<&str>,
) -> Vec<AgentModel> {
    let mut models: Vec<AgentModel> = declared
        .iter()
        .map(|choice| AgentModel {
            default_effort: None,
            variants: Vec::new(),
            id: choice.id.clone(),
            label: declared_label(&choice.id, &choice.label, listed),
            default: choice.default,
            efforts: offered_levels(&choice.id, choice.efforts.as_deref(), listed),
            source: ModelSource::Declared,
        })
        .collect();
    let mut named: HashSet<&str> = declared.iter().map(|choice| choice.id.as_str()).collect();
    for item in listed {
        if named.insert(item.id.as_str()) {
            models.push(AgentModel {
                id: item.id.clone(),
                label: item.label.clone(),
                default: false,
                efforts: item.efforts.clone(),
                source: ModelSource::Discovered,
                variants: item.variants.clone(),
                default_effort: item.default_effort.clone(),
            });
        }
    }
    let mut featured = featured_rows(&models, declared);
    if let Some(prefix) = featured_prefix {
        for (index, model) in models.iter().enumerate() {
            if model.id.starts_with(prefix) && !featured.contains(&index) {
                featured.push(index);
            }
        }
    }
    let mut slots: Vec<Option<AgentModel>> = models.into_iter().map(Some).collect();
    let mut ordered: Vec<AgentModel> = featured
        .iter()
        .filter_map(|&index| slots[index].take())
        .collect();
    ordered.extend(slots.into_iter().flatten());
    ordered
}

/// The (kind, account) a listing is kept for. `account` is `None` for the vendor's usual home.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ListingKey {
    pub kind: String,
    pub account: Option<String>,
}

/// A listing the vendor CLI answered, and when it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub at_ms: u64,
    pub models: Vec<Listed>,
}

/// A listing that failed, and when it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub at_ms: u64,
    pub error: ModelListingError,
}

/// The program file a `pi-table` listing ran from: its resolved path, size and modified time (decision 0166, amendment). Its
/// listing runs once per stamp, so an installed version of the program is run at most once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStamp {
    path: PathBuf,
    len: u64,
    modified_ms: u64,
}

/// A listing as it is kept on disk (decision 0166, amendment): the account it is for, the program version it ran from
/// (set for `pi-table` listings), when it answered and its rows. A restart reads it back so a timed-out or failed fetch
/// keeps the last good list instead of falling back to an empty picker, and an installed `pi-table` version runs once.
#[derive(Serialize, Deserialize)]
struct StoredListing {
    account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stamp: Option<ProgramStamp>,
    at_ms: u64,
    models: Vec<Listed>,
}

/// On-disk representation of a kind's stored listings: a list per account, with a single-entry fallback for files written
/// by older builds.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredListings {
    Many(Vec<StoredListing>),
    One(StoredListing),
}

impl StoredListings {
    fn into_vec(self) -> Vec<StoredListing> {
        match self {
            Self::Many(entries) => entries,
            Self::One(entry) => vec![entry],
        }
    }
}

impl ProgramStamp {
    /// The stamp of the program file at `path`, or `None` when its metadata cannot be read. Nothing runs to read it:
    /// `--version` is not asked, since it may provision the agent home too.
    pub fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            path: path.to_path_buf(),
            len: metadata.len(),
            modified_ms: u64::try_from(modified.as_millis()).unwrap_or(u64::MAX),
        })
    }
}

/// What is known about one listing: the latest answer, and the latest failure when that came after the answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub listed: Option<Fetched>,
    pub failed: Option<Failed>,
    /// The program stamp the latest outcome came from. Set for a `pi-table` listing only (decision 0166, amendment).
    pub stamp: Option<ProgramStamp>,
}

impl Entry {
    /// When the latest fetch of this listing happened, as an answer or a failure.
    fn touched_ms(&self) -> u64 {
        let answered = self.listed.as_ref().map(|listing| listing.at_ms);
        let failed = self.failed.as_ref().map(|failure| failure.at_ms);
        answered.max(failed).unwrap_or(0)
    }
}

/// The listings the service keeps, shared by every call, behind one lock. Held in memory and persisted per kind in its
/// profile, so a restart keeps the last good listing across timeouts and does not re-run a `pi-table` version (decision
/// 0166, amendment).
#[derive(Debug, Default)]
pub struct ModelCache {
    state: Mutex<CacheState>,
    /// Serialises read-modify-write access to `<profile>/agents/model-listings/<kind>.json`.
    /// Lock order: never acquire `state` while holding `file_io`.
    file_io: Mutex<()>,
    /// The profile the on-disk listings are kept in; `None` keeps every listing in memory only.
    profile: Option<PathBuf>,
}

/// What the cache holds: the latest answer per listing, and the listings running now.
#[derive(Debug, Default)]
struct CacheState {
    entries: HashMap<ListingKey, Entry>,
    running: HashMap<ListingKey, Arc<Running>>,
    /// The background listings `agent.kinds` has started and that have not ended yet (decision 0166, amendment).
    background: HashSet<ListingKey>,
    /// When a background listing was last refused before it could run (no usable home, a kind no longer enabled), so
    /// none is started again for [`FAILURE_FRESH_MS`]. A refusal is never served as an answer.
    refused: HashMap<ListingKey, u64>,
}

/// A background listing marked as started (decision 0166, amendment). Dropping it, as when its thread ends or panics, or
/// when the thread cannot be spawned, marks it as ended, so the next `agent.kinds` may start another.
#[derive(Debug)]
pub struct BackgroundListing {
    cache: Arc<ModelCache>,
    key: ListingKey,
}

impl BackgroundListing {
    /// The (kind, account) this listing is for.
    pub fn key(&self) -> &ListingKey {
        &self.key
    }

    /// Remembers that the listing was refused before it ran, at `at_ms`, so none is started again for a while.
    pub fn refused(&self, at_ms: u64) {
        let mut state = self
            .cache
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.refused.insert(self.key.clone(), at_ms);
    }
}

impl Drop for BackgroundListing {
    fn drop(&mut self) {
        let mut state = self
            .cache
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.background.remove(&self.key);
    }
}

/// A listing that is running. A call that finds it waits on the listing's condition variable for the answer, so waiting
/// costs no thread (decision 0166).
#[derive(Debug, Default)]
pub struct Running {
    /// The answer, once the listing has finished.
    answer: Mutex<Option<Entry>>,
    ready: Condvar,
    /// Set when the account or kind changed while the listing ran. Its answer still reaches the calls that wait for it,
    /// but nothing is cached from it.
    superseded: AtomicBool,
}

impl Running {
    /// The listing's answer, waiting until the listing has finished.
    pub fn wait(&self) -> Entry {
        let mut answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(entry) = answer.as_ref() {
                return entry.clone();
            }
            answer = self
                .ready
                .wait(answer)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Hands the answer to every call that waits for the listing.
    fn settle(&self, entry: &Entry) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(entry.clone());
        self.ready.notify_all();
    }
}

/// What a call gets for one listing (decision 0166).
#[derive(Debug)]
pub enum Claim<'a> {
    /// A fresh answer is cached, so no vendor CLI runs.
    Fresh(Entry),
    /// A listing for the same key is running: its answer is this call's answer.
    Waiting(Arc<Running>),
    /// This call runs the listing, and reports its outcome with [`Leader::finish`].
    Lead(Leader<'a>),
}

/// The call that runs a listing. If it is dropped before it finishes, as by a panic, the listing settles with a failure, so
/// the calls waiting for it do not wait forever.
#[derive(Debug)]
pub struct Leader<'a> {
    cache: &'a ModelCache,
    key: ListingKey,
    running: Arc<Running>,
    started_ms: u64,
    /// The program stamp the listing runs for, recorded with its outcome (decision 0166, amendment).
    stamp: Option<ProgramStamp>,
    finished: bool,
}

impl Leader<'_> {
    /// Reports the outcome to this call and to the calls waiting for the listing, and returns the answer.
    pub fn finish(mut self, outcome: Result<Vec<Listed>, ModelListingError>) -> Entry {
        self.finished = true;
        self.cache.settle(
            &self.key,
            &self.running,
            self.started_ms,
            self.stamp.clone(),
            outcome,
        )
    }
}

impl Drop for Leader<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let error = listing_error(
                ModelListingFailure::Failed,
                "the listing ended without an answer",
            );
            self.cache.settle(
                &self.key,
                &self.running,
                self.started_ms,
                self.stamp.clone(),
                Err(error),
            );
        }
    }
}

impl ModelCache {
    /// A cache that keeps the listings of `profile` on disk as well as in memory.
    pub fn in_profile(profile: PathBuf) -> Self {
        Self {
            state: Mutex::default(),
            file_io: Mutex::default(),
            profile: Some(profile),
        }
    }

    /// What a call gets for `key` at `now_ms`: the cached answer while it is fresh (unless `refresh` asks again), the answer
    /// of a listing already running for the key, or the lead of a new listing. Concurrent first requests share one listing.
    pub fn claim(&self, key: &ListingKey, now_ms: u64, refresh: bool) -> Claim<'_> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.adopt_stored(&mut state, key);
        if !refresh && let Some(entry) = fresh_entry(state.entries.get(key), now_ms) {
            return Claim::Fresh(entry);
        }
        self.lead(&mut state, key, now_ms, None)
    }

    /// What a call gets for a `pi-table` listing, which runs once per program stamp (decision 0166, amendment): the cached
    /// outcome while it came from `stamp`, however old it is, since no refresh asks it again. Otherwise the call waits for
    /// a running listing or leads a new one, which records `stamp` with its outcome, so a failure of that program is kept
    /// too. Without a stamp, nothing is served as fresh.
    pub fn claim_stamped(
        &self,
        key: &ListingKey,
        stamp: Option<&ProgramStamp>,
        now_ms: u64,
    ) -> Claim<'_> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.adopt_stored(&mut state, key);
        if let Some(stamp) = stamp
            && let Some(entry) = state
                .entries
                .get(key)
                .filter(|entry| entry.stamp.as_ref() == Some(stamp))
        {
            return Claim::Fresh(entry.clone());
        }
        self.lead(&mut state, key, now_ms, stamp.cloned())
    }

    /// The listing already running for `key`, or the lead of a new one, which records `stamp` with its outcome.
    fn lead(
        &self,
        state: &mut CacheState,
        key: &ListingKey,
        now_ms: u64,
        stamp: Option<ProgramStamp>,
    ) -> Claim<'_> {
        if let Some(running) = state.running.get(key) {
            return Claim::Waiting(Arc::clone(running));
        }
        let running = Arc::new(Running::default());
        state.running.insert(key.clone(), Arc::clone(&running));
        Claim::Lead(Leader {
            cache: self,
            key: key.clone(),
            running,
            started_ms: now_ms,
            stamp,
            finished: false,
        })
    }

    /// Drops the answer for `key`. A listing running for it still answers its own callers, but caches nothing.
    pub fn invalidate(&self, key: &ListingKey) {
        self.forget_stored_entry(key);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.entries.remove(key);
        state.refused.remove(key);
        if let Some(running) = state.running.remove(key) {
            running.superseded.store(true, Ordering::SeqCst);
        }
    }

    /// Drops the answer of `account` of `kind`: it was signed in, imported, removed, or made active (decision 0166).
    pub fn invalidate_account(&self, kind: &str, account: &str) {
        self.invalidate(&ListingKey {
            kind: kind.to_owned(),
            account: Some(account.to_owned()),
        });
    }

    /// Drops the answers a default request uses when the kind's active account moves from `previous` to `current`: the
    /// usual home's, and those of both accounts (decision 0166).
    pub fn invalidate_defaults(&self, kind: &str, previous: Option<&str>, current: Option<&str>) {
        self.invalidate(&ListingKey {
            kind: kind.to_owned(),
            account: None,
        });
        for account in [previous, current].into_iter().flatten() {
            self.invalidate_account(kind, account);
        }
    }

    /// Drops every answer and every running listing of `kind`, whatever its account: its package was removed (decision 0166).
    pub fn invalidate_kind(&self, kind: &str) {
        self.forget_stored(kind);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.entries.retain(|key, _| key.kind != kind);
        state.refused.retain(|key, _| key.kind != kind);
        state.running.retain(|key, running| {
            let keep = key.kind != kind;
            if !keep {
                running.superseded.store(true, Ordering::SeqCst);
            }
            keep
        });
    }

    /// Marks a background listing for `key` as started, unless the cache holds a fresh answer for it, a listing for it is
    /// running, a background listing for it has not ended, or one was refused less than [`FAILURE_FRESH_MS`] ago. The
    /// mark lasts until the returned guard is dropped, so at most one starts.
    pub fn start_background(
        self: &Arc<Self>,
        key: &ListingKey,
        now_ms: u64,
    ) -> Option<BackgroundListing> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .refused
            .retain(|_, at_ms| now_ms.saturating_sub(*at_ms) < FAILURE_FRESH_MS);
        if fresh_entry(state.entries.get(key), now_ms).is_some()
            || state.running.contains_key(key)
            || state.background.contains(key)
            || state.refused.contains_key(key)
        {
            return None;
        }
        state.background.insert(key.clone());
        Some(BackgroundListing {
            cache: Arc::clone(self),
            key: key.clone(),
        })
    }

    /// The models of the last listing the vendor CLI answered for `key`, however old; `None` when none answered. Reading
    /// it never starts a listing.
    pub fn last_listing(&self, key: &ListingKey) -> Option<Vec<Listed>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.adopt_stored(&mut state, key);
        let listed = state.entries.get(key)?.listed.as_ref()?;
        Some(listed.models.clone())
    }

    /// The file a kind's listings are kept in, when the cache is bound to a profile and the kind id is valid.
    fn stored_path(&self, kind: &str) -> Option<PathBuf> {
        model_listing_file(self.profile.as_deref()?, kind)
    }

    /// Reads every stored listing entry for `path`, tolerating missing or corrupt files.
    fn read_stored_entries(path: &Path) -> Vec<StoredListing> {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<StoredListings>(&bytes).ok())
            .map(StoredListings::into_vec)
            .unwrap_or_default()
    }

    /// Reads the listing kept on disk for `key` into the cache, when the cache holds no entry for it: a restart then
    /// answers from it while fresh, and a failed or timed-out run keeps it as the last good list (decision 0166,
    /// amendment). A file with no entry for this account, or one that does not read, is no listing.
    fn adopt_stored(&self, state: &mut CacheState, key: &ListingKey) {
        if state.entries.contains_key(key) {
            return;
        }
        let Some(path) = self.stored_path(&key.kind) else {
            return;
        };
        let stored = {
            let _io = self.file_io.lock().unwrap_or_else(PoisonError::into_inner);
            Self::read_stored_entries(&path)
                .into_iter()
                .find(|entry| entry.account == key.account)
        };
        let Some(stored) = stored else {
            return;
        };
        state.entries.insert(
            key.clone(),
            Entry {
                listed: Some(Fetched {
                    at_ms: stored.at_ms,
                    models: stored.models,
                }),
                failed: None,
                stamp: stored.stamp,
            },
        );
        evict_oldest(&mut state.entries);
    }

    /// Keeps a successful listing on disk for its `(kind, account)`. A file that cannot be written costs one more run later.
    fn store_listing(&self, key: &ListingKey, stamp: Option<&ProgramStamp>, fetched: &Fetched) {
        let Some(path) = self.stored_path(&key.kind) else {
            return;
        };
        let _io = self.file_io.lock().unwrap_or_else(PoisonError::into_inner);
        let mut entries = Self::read_stored_entries(&path);
        entries.retain(|entry| entry.account != key.account);
        entries.push(StoredListing {
            account: key.account.clone(),
            stamp: stamp.cloned(),
            at_ms: fetched.at_ms,
            models: fetched.models.clone(),
        });
        if let Ok(text) = serde_json::to_string(&entries) {
            let _ = write_atomically(&path, &text);
        }
    }

    /// Removes `key.account`'s stored listing from its kind's file, deleting the file when no other account remains.
    fn forget_stored_entry(&self, key: &ListingKey) {
        let Some(path) = self.stored_path(&key.kind) else {
            return;
        };
        let _io = self.file_io.lock().unwrap_or_else(PoisonError::into_inner);
        let mut entries = Self::read_stored_entries(&path);
        let before = entries.len();
        entries.retain(|entry| entry.account != key.account);
        if entries.is_empty() {
            let _ = fs::remove_file(&path);
        } else if entries.len() != before
            && let Ok(text) = serde_json::to_string(&entries)
        {
            let _ = write_atomically(&path, &text);
        }
    }

    /// Removes the file a kind's listing is kept in, so a restart does not read back a listing that was dropped.
    fn forget_stored(&self, kind: &str) {
        if let Some(path) = self.stored_path(kind) {
            let _io = self.file_io.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = fs::remove_file(path);
        }
    }

    /// Stores the outcome of a listing unless the listing was superseded, and returns the answer for its callers.
    fn settle(
        &self,
        key: &ListingKey,
        running: &Arc<Running>,
        at_ms: u64,
        stamp: Option<ProgramStamp>,
        outcome: Result<Vec<Listed>, ModelListingError>,
    ) -> Entry {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = match outcome {
            Ok(models) => Entry {
                listed: Some(Fetched { at_ms, models }),
                failed: None,
                stamp,
            },
            Err(error) => Entry {
                listed: state
                    .entries
                    .get(key)
                    .and_then(|cached| cached.listed.clone()),
                failed: Some(Failed { at_ms, error }),
                stamp,
            },
        };
        let superseded = running.superseded.load(Ordering::SeqCst);
        if !superseded {
            state.entries.insert(key.clone(), entry.clone());
            evict_oldest(&mut state.entries);
        }
        if state
            .running
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, running))
        {
            state.running.remove(key);
        }
        drop(state);
        if entry.failed.is_none()
            && !superseded
            && let Some(fetched) = entry.listed.as_ref()
        {
            self.store_listing(key, entry.stamp.as_ref(), fetched);
        }
        running.settle(&entry);
        entry
    }
}

/// The entry when its latest fetch is still fresh at `now_ms`: a listing for [`LISTING_FRESH_MS`], or a failure for
/// [`FAILURE_FRESH_MS`] when the failure is the latest fetch.
fn fresh_entry(entry: Option<&Entry>, now_ms: u64) -> Option<Entry> {
    let entry = entry?;
    let (at_ms, window_ms) = match (&entry.failed, &entry.listed) {
        (Some(failed), listed)
            if listed
                .as_ref()
                .is_none_or(|listing| failed.at_ms >= listing.at_ms) =>
        {
            (failed.at_ms, FAILURE_FRESH_MS)
        }
        (_, Some(listing)) => (listing.at_ms, LISTING_FRESH_MS),
        _ => return None,
    };
    (now_ms.saturating_sub(at_ms) < window_ms).then(|| entry.clone())
}

#[cfg(test)]
impl ModelCache {
    /// The entry for `key` when its latest fetch is still fresh at `now_ms`.
    fn fresh(&self, key: &ListingKey, now_ms: u64) -> Option<Entry> {
        fresh_entry(self.get(key).as_ref(), now_ms)
    }

    /// The entry for `key`, however old its fetch is.
    fn get(&self, key: &ListingKey) -> Option<Entry> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .get(key)
            .cloned()
    }

    /// Stores a listing the vendor CLI answered; it clears an earlier failure.
    fn record_listing(&self, key: ListingKey, at_ms: u64, models: Vec<Listed>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.entries.entry(key).or_default();
        entry.listed = Some(Fetched { at_ms, models });
        entry.failed = None;
        evict_oldest(&mut state.entries);
    }

    /// Stores a failed listing. The last answer, if there is one, is kept beside it.
    fn record_failure(&self, key: ListingKey, at_ms: u64, error: ModelListingError) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.entries.entry(key).or_default().failed = Some(Failed { at_ms, error });
        evict_oldest(&mut state.entries);
    }
}

/// Drops the listing fetched least recently while more than [`MAX_LISTINGS`] are held.
fn evict_oldest(entries: &mut HashMap<ListingKey, Entry>) {
    while entries.len() > MAX_LISTINGS {
        let oldest = entries
            .iter()
            .min_by_key(|(_, entry)| entry.touched_ms())
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else {
            break;
        };
        entries.remove(&oldest);
    }
}

/// Groups the variants of a listing whose labels name their level (`group_levels`, decision 0166, amendment): `Name (Level)`
/// with `Level` one of the kind's effort `levels`, and an id ending in `-<level>`. The variants become one row, with the
/// id before that suffix, the label `Name`, and the levels in listed order. Every other row names no level and takes none.
fn group_levels_of(rows: Vec<Listed>, levels: &[String]) -> Vec<Listed> {
    let mut grouped: Vec<Listed> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let Some((base, name, level)) = variant_of(&row, levels) else {
            grouped.push(Listed {
                default_effort: None,
                variants: Vec::new(),
                efforts: Some(Vec::new()),
                ..row
            });
            continue;
        };
        match position.get(&base) {
            Some(&index) => {
                let known = grouped[index].efforts.get_or_insert_with(Vec::new);
                if !known.contains(&level) {
                    known.push(level);
                }
            }
            None => {
                position.insert(base.clone(), grouped.len());
                grouped.push(Listed {
                    default_effort: Some(level.clone()),
                    variants: Vec::new(),
                    id: base,
                    label: name,
                    efforts: Some(vec![level]),
                    resolved: None,
                    replaces_declared: false,
                });
            }
        }
    }
    for row in &mut grouped {
        if let Some(efforts) = row.efforts.as_mut() {
            sort_by_declared(efforts, levels);
        }
    }
    grouped
}

/// Sorts a grouped model's levels by the kind's declared order, lowest first. A level the kind does not declare keeps its
/// listed position after the known ones.
fn sort_by_declared(levels: &mut [String], declared: &[String]) {
    levels.sort_by_key(|level| {
        declared
            .iter()
            .position(|known| known == level)
            .unwrap_or(usize::MAX)
    });
}

/// Groups the rows whose labels name a variant (`group_variants`): `Name (Variant)` rows that share `Name` become one row,
/// with the id and the label `Name` of the first listed variant (the default) and every variant in listed order. A row
/// whose name no other row shares stays as it is. A grouped row names no effort and takes none.
fn group_named_variants(rows: Vec<Listed>) -> Vec<Listed> {
    let named: Vec<Option<(String, String)>> = rows
        .iter()
        .map(|row| name_and_variant(&row.label))
        .collect();
    let mut shared: HashMap<String, usize> = HashMap::new();
    for (name, _) in named.iter().flatten() {
        *shared.entry(name.clone()).or_insert(0) += 1;
    }
    let mut grouped: Vec<Listed> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    for (row, variant) in rows.into_iter().zip(named) {
        let Some((name, label)) =
            variant.filter(|(name, _)| shared.get(name).is_some_and(|&n| n >= 2))
        else {
            grouped.push(row);
            continue;
        };
        let entry = ModelVariant {
            id: row.id.clone(),
            label,
            planner: None,
        };
        match position.get(&name) {
            Some(&index) => grouped[index].variants.push(entry),
            None => {
                position.insert(name.clone(), grouped.len());
                grouped.push(Listed {
                    default_effort: None,
                    label: name,
                    efforts: Some(Vec::new()),
                    variants: vec![entry],
                    ..row
                });
            }
        }
    }
    grouped
}

/// Gives each grouped variant the label of its planner, the listed model its kind names for it (decision 0211), and leaves
/// out a variant whose planner the listing does not name; a row with no variant left goes too. A kind that names no planner
/// keeps its variants as listed.
fn planned_variants(rows: Vec<Listed>, planners: &[VariantPlannerDecl]) -> Vec<Listed> {
    if planners.is_empty() {
        return rows;
    }
    let labels: HashMap<String, String> = rows
        .iter()
        .map(|row| (row.id.clone(), row.label.clone()))
        .collect();
    rows.into_iter()
        .filter_map(|mut row| {
            if row.variants.is_empty() {
                return Some(row);
            }
            row.variants = std::mem::take(&mut row.variants)
                .into_iter()
                .filter_map(|variant| {
                    let planner = planners
                        .iter()
                        .find(|planner| planner.variant == variant.id)?;
                    let label = labels.get(&planner.planner)?;
                    Some(ModelVariant {
                        id: variant.id,
                        label: label.clone(),
                        planner: Some(planner.planner.clone()),
                    })
                })
                .collect();
            row.id = row.variants.first()?.id.clone();
            Some(row)
        })
        .collect()
}

/// The name and the variant of a label `Name (Variant)`; `None` for any other label.
fn name_and_variant(label: &str) -> Option<(String, String)> {
    let (name, variant) = label.strip_suffix(')')?.rsplit_once(" (")?;
    let (name, variant) = (name.trim(), variant.trim());
    (!name.is_empty() && !variant.is_empty()).then(|| (name.to_owned(), variant.to_owned()))
}

/// The base id, the name and the level of a variant row, when its label is `Name (Level)` and its id ends in `-<level>`.
fn variant_of(row: &Listed, levels: &[String]) -> Option<(String, String, String)> {
    let (name, level) = row.label.strip_suffix(')')?.rsplit_once(" (")?;
    let level = level.to_ascii_lowercase();
    let base = row.id.strip_suffix(format!("-{level}").as_str())?;
    let name = name.trim();
    (levels.contains(&level) && !base.is_empty() && !name.is_empty())
        .then(|| (base.to_owned(), name.to_owned(), level))
}

/// The listed rows with only the effort levels the kind declares. A run that names a level the kind does not declare is
/// refused (decision 0094), so such a level is not offered (decision 0166, amendment). A kind that declares no levels keeps
/// every level a listing gives.
fn within_declared_levels(mut listed: Vec<Listed>, decl: &KindDecl) -> Vec<Listed> {
    let Some(effort) = decl
        .effort
        .as_ref()
        .filter(|effort| !effort.levels.is_empty())
    else {
        return listed;
    };
    for row in &mut listed {
        if let Some(levels) = row.efforts.as_mut() {
            levels.retain(|level| effort.levels.iter().any(|declared| declared.id == *level));
        }
    }
    listed
}

/// Formats an `agent.models` view from `declared` and the cached `entry`. When `CodexAppServer`
/// returns a non-empty live account listing, only the discovered account-supported models are
/// exposed so unsupported static declarations cannot leak into pickers or routing.
fn view_for_format(
    format: ListingFormat,
    declared: &[ModelChoiceDecl],
    entry: Option<&Entry>,
    featured_prefix: Option<&str>,
) -> AgentModels {
    let use_only_discovered = format == ListingFormat::CodexAppServer
        && entry
            .and_then(|entry| entry.listed.as_ref())
            .is_some_and(|listing| !listing.models.is_empty());
    let effective_declared = if use_only_discovered { &[] } else { declared };
    view(effective_declared, entry, featured_prefix)
}

/// The result of `agent.models` for a kind: the merged models, the time of the listing they come from, and the latest
/// failure. `entry` is `None` when nothing has been listed for the account yet.
pub fn view(
    declared: &[ModelChoiceDecl],
    entry: Option<&Entry>,
    featured_prefix: Option<&str>,
) -> AgentModels {
    let listed = entry.and_then(|entry| entry.listed.as_ref());
    let listed_models = match listed {
        Some(listing) => listing.models.as_slice(),
        None => &[],
    };
    let models = merge(declared, listed_models, featured_prefix);
    // The featured prefix's rows are featured and lead the list, so their count is how many a picker shows first.
    // Never report `Some(0)`: an empty or non-matching list falls back to the picker's default row count rather than
    // collapsing all rows behind "More models".
    let featured = featured_prefix.and_then(|prefix| {
        let count = models
            .iter()
            .filter(|model| model.id.starts_with(prefix))
            .count() as u32;
        (count > 0).then_some(count)
    });
    AgentModels {
        models,
        fetched_at_ms: listed.map(|listing| listing.at_ms),
        error: entry
            .and_then(|entry| entry.failed.as_ref())
            .map(|failed| failed.error.clone()),
        featured,
    }
}

/// The listing time limit for a value of [`LISTING_TIMEOUT_ENV`]: whole milliseconds above zero. Any other value, or none,
/// is [`LISTING_TIMEOUT`].
pub(crate) fn listing_timeout_from(value: Option<&str>) -> Duration {
    timeout_from(value, LISTING_TIMEOUT)
}

/// The on-demand listing time limit for a value of [`ON_DEMAND_LISTING_TIMEOUT_ENV`], read as [`listing_timeout_from`] reads
/// its value (decision 0166, amendment).
pub(crate) fn on_demand_listing_timeout_from(value: Option<&str>) -> Duration {
    timeout_from(value, ON_DEMAND_LISTING_TIMEOUT)
}

/// Whole milliseconds above zero from `value`, or `default`.
fn timeout_from(value: Option<&str>, default: Duration) -> Duration {
    value
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map_or(default, Duration::from_millis)
}

/// The error of a vendor CLI that could not be started: missing when its program is not found, else failed.
fn spawn_error(error: io::Error) -> ModelListingError {
    let code = if error.kind() == io::ErrorKind::NotFound {
        ModelListingFailure::CliMissing
    } else {
        ModelListingFailure::Failed
    };
    listing_error(code, "the vendor CLI could not be started")
}

/// The error of a listing whose output passed [`LISTING_OUTPUT_LIMIT`]: the output is too large to read, not a vendor CLI that
/// exited without listing.
fn too_large() -> ModelListingError {
    listing_error(
        ModelListingFailure::Failed,
        &format!(
            "the listing is too large: its output is over {} MiB",
            LISTING_OUTPUT_LIMIT / (1024 * 1024)
        ),
    )
}

fn listing_error(code: ModelListingFailure, message: &str) -> ModelListingError {
    ModelListingError {
        code,
        message: message.to_owned(),
    }
}

impl Agents {
    /// The models `kind`'s picker offers for `account` (decision 0166): the declared choices, then what the kind's vendor
    /// CLI lists for the account. Without `account` the kind's active account is listed, or the vendor's usual home when
    /// the kind has none. A kind that declares no listing answers with its declared choices alone. The vendor CLI is
    /// asked only when the cache holds no fresh answer, or when `refresh` asks again.
    pub fn agent_models(
        &self,
        kind: &str,
        account: Option<&str>,
        refresh: bool,
    ) -> Result<AgentModels, AgentError> {
        self.require_enabled_kind(kind)?;
        let (decl, program) = self.listing_kind(kind)?;
        let declared = match &decl.model {
            Some(model) => model.choices.as_slice(),
            None => &[],
        };
        let Some(discover) = decl
            .model
            .as_ref()
            .and_then(|model| model.discover.as_ref())
        else {
            return Ok(view(declared, None, None));
        };
        let home = self.listing_home(&decl, kind, account)?;
        let key = ListingKey {
            kind: kind.to_owned(),
            account: home.as_ref().map(|(id, _)| id.clone()),
        };
        let now = u64::try_from(now_ms()).unwrap_or(0);
        // A `pi-table` listing runs once per program stamp, whatever `refresh` asks (decision 0166, amendment).
        let pi_table = discover.format == ListingFormat::PiTable;
        let stamp = program
            .as_deref()
            .filter(|_| pi_table)
            .and_then(ProgramStamp::of);
        let claim = if pi_table {
            self.model_cache().claim_stamped(&key, stamp.as_ref(), now)
        } else {
            self.model_cache().claim(&key, now, refresh)
        };
        let entry = match claim {
            Claim::Fresh(entry) => entry,
            Claim::Waiting(running) => running.wait(),
            Claim::Lead(leader) => {
                let outcome = match &program {
                    None => Err(listing_error(
                        ModelListingFailure::CliMissing,
                        "the kind's program was not found",
                    )),
                    Some(_) if pi_table && stamp.is_none() => Err(listing_error(
                        ModelListingFailure::Failed,
                        "the kind's program cannot be read",
                    )),
                    Some(program) => self.list_models(&decl, program, discover, home.as_ref()),
                };
                leader.finish(outcome)
            }
        };
        Ok(view_for_format(
            discover.format,
            declared,
            Some(&entry),
            discover.featured_prefix.as_deref(),
        ))
    }

    /// Gives each kind's model choices the versioned labels of the catalog's last listing for the kind's default request
    /// (decision 0166, amendment): its active account, else the vendor's usual home when the kind has never had an
    /// account. A detected, enabled kind that discovers and has an active account whose listing is missing or stale gets
    /// one listing started in the background; the answer never waits for it, and its labels show on a later call.
    pub(crate) fn version_kind_labels(&self, catalog: &Catalog, kinds: &mut [AgentKind]) {
        for kind in kinds {
            let Some(model) = kind.model.as_mut() else {
                continue;
            };
            let account = match self.store().get_active_agent_account(&kind.id) {
                Ok(Some(id)) => Some(id),
                Ok(None) if matches!(self.store().kind_has_had_account(&kind.id), Ok(false)) => {
                    None
                }
                _ => continue,
            };
            let key = ListingKey {
                kind: kind.id.clone(),
                account,
            };
            if let Some(listed) = self.model_cache().last_listing(&key) {
                version_choices(&mut model.choices, &listed);
            }
            // A `pi-table` listing is only ever run on demand, since its program may provision (decision 0166, amendment).
            let background = catalog.find(&kind.id).is_some_and(|entry| {
                entry.enabled()
                    && entry
                        .valid()
                        .and_then(|decl| decl.model.as_ref())
                        .and_then(|model| model.discover.as_ref())
                        .is_some_and(|discover| discover.format != ListingFormat::PiTable)
            });
            // An active account with no usable home is refused by the listing anyway, so none is started for it.
            if kind.detected && kind.credentials.imported && background && key.account.is_some() {
                self.list_in_background(key);
            }
        }
    }

    /// Starts one listing for `key` on its own thread, unless one is fresh or under way. It runs as `agent.models` would,
    /// with the account's home, the time limit and the failure rules. Only an answered listing is announced, as an
    /// account change of the kind, so a client reads `agent.kinds` again; a failure is dropped and the label stays.
    /// A refusal (the listing could not run, as for an account with no usable home) is remembered for the failure window,
    /// so repeated calls do not start it again; the guard ends the mark however the thread ends, a panic included.
    fn list_in_background(&self, key: ListingKey) {
        let now = u64::try_from(now_ms()).unwrap_or(0);
        let Some(listing) = self.model_cache().start_background(&key, now) else {
            return;
        };
        let agents = self.clone();
        // A thread that cannot be spawned drops its closure, and with it the guard.
        let _ = thread::Builder::new()
            .name("model-listing".to_owned())
            .spawn(move || {
                let key = listing.key();
                match agents.agent_models(&key.kind, key.account.as_deref(), false) {
                    Ok(models) if models.error.is_none() && models.fetched_at_ms.is_some() => {
                        agents.notify(Change::Models(key.kind.clone()));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        listing.refused(u64::try_from(now_ms()).unwrap_or(0));
                        tracing::debug!(kind = %key.kind, %error, "a background model listing was refused");
                    }
                }
            });
    }

    /// Refuses a start that names an effort for a model the kind's last listing gives no levels (a `group_levels` kind's
    /// ungrouped row), or an effort not offered by a planned variant's planner model (such as Antigravity's Orchestrator
    /// variants, decision 0211). Only a listing the cache holds is read; a kind that was never listed passes.
    pub(crate) fn check_grouped_effort(
        &self,
        decl: &KindDecl,
        kind: &str,
        account: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), AgentError> {
        let grouped = decl
            .model
            .as_ref()
            .and_then(|model| model.discover.as_ref())
            .is_some_and(|discover| discover.group_levels);
        let (true, Some(model), Some(effort)) = (grouped, model, effort) else {
            return Ok(());
        };
        let key = ListingKey {
            kind: kind.to_owned(),
            account: account.map(str::to_owned),
        };
        let Some(listed) = self.model_cache().last_listing(&key) else {
            return Ok(());
        };
        if let Some(planner) = decl.planner_of(Some(model)) {
            if let Some(planner_row) = listed.iter().find(|row| row.id == planner)
                && let Some(efforts) = planner_row.efforts.as_ref()
            {
                if efforts.is_empty() {
                    return Err(AgentError::new(
                        codes::REQUEST_INVALID_PARAMS,
                        format!(
                            "model {model} takes no effort, so effort {effort} cannot be passed"
                        ),
                    ));
                }
                if !efforts.iter().any(|allowed| allowed == effort) {
                    return Err(AgentError::new(
                        codes::REQUEST_INVALID_PARAMS,
                        format!(
                            "model {model} does not offer effort {effort} (available: {})",
                            efforts.join(", ")
                        ),
                    ));
                }
            }
            return Ok(());
        }
        match listed.iter().find(|row| row.id == model) {
            Some(row) if row.efforts.as_ref().is_some_and(Vec::is_empty) => Err(AgentError::new(
                codes::REQUEST_INVALID_PARAMS,
                format!("model {model} takes no effort, so effort {effort} cannot be passed"),
            )),
            _ => Ok(()),
        }
    }

    /// Drops the cached listings a change to `account` of `kind` can make wrong (decision 0166): the account's own, and the
    /// ones the default request uses now, which are the usual home's and the active account's.
    pub(crate) fn forget_listings(&self, kind: &str, account: &str) {
        let active = self.store().get_active_agent_account(kind).ok().flatten();
        self.model_cache().invalidate_account(kind, account);
        self.model_cache()
            .invalidate_defaults(kind, active.as_deref(), active.as_deref());
    }

    /// The kind's declaration and the program it runs, or `None` for the program when no candidate resolves on the
    /// agent's search `PATH`. Respects standing `program` launch settings and requires the kind to be declared,
    /// valid and enabled.
    fn listing_kind(&self, kind: &str) -> Result<(KindDecl, Option<PathBuf>), AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let entry = catalog.find(kind).ok_or_else(|| {
            AgentError::new(codes::AGENT_KIND_NOT_FOUND, format!("no agent kind {kind}"))
        })?;
        let decl = entry.valid().ok_or_else(|| {
            AgentError::new(
                codes::AGENT_NOT_INSTALLED,
                format!(
                    "agent kind {kind} is invalid: {}",
                    entry.problems.join("; ")
                ),
            )
        })?;
        let search = self.program_search();
        let settings = self.standing_settings(kind)?;
        let program = match &settings.program {
            Some(program) => resolve(program, &search),
            None => resolve_first(&decl.program, &search),
        };
        Ok((decl.clone(), program))
    }

    /// The account a listing runs for and its home (decision 0166), read as a run reads it: the named account, else the
    /// active one, else none. An account with no usable home is refused, and its home is repaired first (decision 0099).
    fn listing_home(
        &self,
        decl: &KindDecl,
        kind: &str,
        account: Option<&str>,
    ) -> Result<Option<(String, PathBuf)>, AgentError> {
        let id = match account {
            Some(id) => {
                self.account_of(kind, id)?;
                id.to_owned()
            }
            None => match self.store().get_active_agent_account(kind)? {
                Some(id) => id,
                None if self.store().kind_has_had_account(kind)? => {
                    return Err(AgentError::new(
                        codes::AGENT_CREDENTIALS_INVALID,
                        format!(
                            "the active account for {kind} was removed; choose or add an account"
                        ),
                    ));
                }
                None => return Ok(None),
            },
        };
        let _gate = credentials::lock_homes();
        let home = credentials::usable_account_home(self.profile_dir(), kind, &id)?.ok_or_else(
            || {
                AgentError::new(
                    codes::AGENT_CREDENTIALS_INVALID,
                    format!(
                        "the account of agent kind {kind} has no credential home; sign in again or remove it"
                    ),
                )
            },
        )?;
        repair_state(decl, &home)?;
        Ok(Some((id, home)))
    }

    /// How long the listing of `discover` may run: a kind's own `timeout_ms` when declared, else the longer on-demand
    /// limit for `pi-table` (decision 0166, amendment), else the normal listing limit.
    fn timeout_for(&self, discover: &DiscoverDecl) -> Duration {
        if let Some(timeout_ms) = discover.timeout_ms {
            Duration::from_millis(timeout_ms)
        } else if discover.format == ListingFormat::PiTable {
            self.on_demand_listing_timeout()
        } else {
            self.listing_timeout()
        }
    }

    /// Runs the kind's listing with the account's home variable set (decision 0166), then reads it. A listing that fails
    /// on an account its check says needs a sign-in is `not_signed_in`, so the picker can offer the sign-in command.
    fn list_models(
        &self,
        decl: &KindDecl,
        program: &Path,
        discover: &DiscoverDecl,
        home: Option<&(String, PathBuf)>,
    ) -> Result<Vec<Listed>, ModelListingError> {
        let home_var = decl
            .credentials
            .as_ref()
            .map(|credentials| credentials.home_env.as_str());
        let home_for_run = match (home, home_var) {
            (Some((_, path)), Some(name)) => Some((name, path.as_path())),
            _ => None,
        };
        let strip = account_strip_names(decl);
        let result = run_listing(
            program,
            discover,
            home_for_run,
            &strip,
            self.timeout_for(discover),
        )
        .and_then(|stdout| {
            let rows = match discover.format {
                ListingFormat::PiTable => pi_table::pi_table_rows(&stdout).ok_or_else(|| {
                    listing_error(
                        ModelListingFailure::Failed,
                        "the vendor CLI printed no model table",
                    )
                })?,
                format => parse_listing(format, &stdout),
            };
            let rows = if discover.group_levels {
                let levels: Vec<String> = decl.effort.as_ref().map_or_else(Vec::new, |effort| {
                    effort.levels.iter().map(|level| level.id.clone()).collect()
                });
                group_levels_of(rows, &levels)
            } else {
                rows
            };
            let rows = if discover.group_variants {
                planned_variants(group_named_variants(rows), &discover.variant_planners)
            } else {
                rows
            };
            let listed = within_declared_levels(rows, decl);
            if listed.is_empty() {
                Err(listing_error(
                    ModelListingFailure::NoModels,
                    "the vendor CLI listed no model MassOrca can use",
                ))
            } else {
                Ok(listed)
            }
        });
        match (result, home) {
            (Err(error), Some((account, _)))
                if matches!(
                    error.code,
                    ModelListingFailure::Failed | ModelListingFailure::NoModels
                ) && self.needs_sign_in(decl, program, account) =>
            {
                Err(listing_error(
                    ModelListingFailure::NotSignedIn,
                    "the account is not signed in",
                ))
            }
            (result, _) => result,
        }
    }

    /// Whether the kind's check reports that `account` needs a sign-in. A kind that declares no check never does.
    fn needs_sign_in(&self, decl: &KindDecl, program: &Path, account: &str) -> bool {
        self.check_verdict(decl, program, account, None)
            .verdict()
            .state
            == AccountState::NeedsSignIn
    }
}

/// Runs `program` with the listing's arguments for at most `timeout` (decision 0166). The home variable is set to `home`
/// when there is one, and the names in `strip` are removed; the process tree is stopped before this returns. The listing
/// succeeds only when it exits with status 0; its stdout is the output.
fn run_listing(
    program: &Path,
    discover: &DiscoverDecl,
    home: Option<(&str, &Path)>,
    strip: &[String],
    timeout: Duration,
) -> Result<String, ModelListingError> {
    if discover.format == ListingFormat::CodexAppServer {
        return app_server::run_listing(program, discover, home, strip, timeout);
    }
    let mut command = massorca_process::command(program);
    command.args(&discover.args);
    if let Some((name, path)) = home {
        command.env(name, path);
    }
    for name in strip {
        command.env_remove(name);
    }
    // One byte past the limit is read, so an output longer than the limit is seen as too large.
    let run = run_capped(
        &mut command,
        discover.stdin.as_deref(),
        timeout,
        LISTING_OUTPUT_LIMIT + 1,
    )
    .map_err(spawn_error)?;
    if run.timed_out {
        return Err(listing_error(
            ModelListingFailure::TimedOut,
            "the vendor CLI did not list its models in time",
        ));
    }
    // A `pi-table` listing reads its table whatever the exit status: a setup that failed may still print one. A run that
    // prints no table is refused when its output is read (decision 0166, amendment).
    if run.exit != Some(0) && discover.format != ListingFormat::PiTable {
        return Err(listing_error(
            ModelListingFailure::Failed,
            "the vendor CLI exited without listing its models",
        ));
    }
    if run.stdout.len() as u64 > LISTING_OUTPUT_LIMIT {
        return Err(too_large());
    }
    Ok(String::from_utf8_lossy(&run.stdout).into_owned())
}

/// What a capped run of a program printed, and how it ended.
#[derive(Debug)]
pub(crate) struct CappedRun {
    /// The exit code; `None` when the program was stopped at its time limit, or ended with no code.
    pub(crate) exit: Option<i32>,
    /// Whether the program was still running at its time limit, and was stopped there.
    pub(crate) timed_out: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Runs `command` for at most `timeout`, with `stdin` written to it when set, and reads each output stream to `limit`
/// bytes. The process tree is stopped before this returns; output a process outside the tree still holds is read for a
/// short grace only.
pub(crate) fn run_capped(
    command: &mut Command,
    stdin: Option<&str>,
    timeout: Duration,
    limit: u64,
) -> io::Result<CappedRun> {
    command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, mut tree) = process_tree::spawn(command)?;
    if let (Some(mut pipe), Some(text)) = (child.stdin.take(), stdin) {
        // Written on a thread of its own, so a program that never reads its stdin cannot hold up the deadline;
        // dropping the pipe closes it.
        let text = text.to_owned();
        thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let stdout = read_capped(child.stdout.take(), limit);
    let stderr = read_capped(child.stderr.take(), limit);
    let exit = wait_until(&mut child, timeout);
    tree.stop();
    Ok(CappedRun {
        exit: exit.flatten(),
        timed_out: exit.is_none(),
        stdout: stdout.recv_timeout(OUTPUT_GRACE).unwrap_or_default(),
        stderr: stderr.recv_timeout(OUTPUT_GRACE).unwrap_or_default(),
    })
}

/// Reads a stream to its end, or to `limit` bytes, on a thread of its own. The bytes arrive on the channel.
fn read_capped<R: Read + Send + 'static>(stream: Option<R>, limit: u64) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(stream) = stream {
            let _ = stream.take(limit).read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

/// The child's exit code once it exits before `timeout`: the outer `None` when it ran past the deadline, and then it is
/// killed. The inner `None` is a child that ended with no code, such as one stopped by a signal.
fn wait_until(child: &mut Child, timeout: Duration) -> Option<Option<i32>> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.code()),
            Ok(None) if started.elapsed() < timeout => thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(id: &str, label: &str, default: bool, efforts: Option<&[&str]>) -> ModelChoiceDecl {
        ModelChoiceDecl {
            id: id.to_owned(),
            label: label.to_owned(),
            default,
            efforts: efforts.map(|levels| levels.iter().map(|level| (*level).to_owned()).collect()),
            fast: false,
        }
    }

    fn listed(id: &str) -> Vec<Listed> {
        vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: id.to_owned(),
            label: id.to_owned(),
            efforts: None,
            resolved: None,
            replaces_declared: false,
        }]
    }

    fn key(kind: &str, account: Option<&str>) -> ListingKey {
        ListingKey {
            kind: kind.to_owned(),
            account: account.map(str::to_owned),
        }
    }

    fn failure(code: ModelListingFailure, message: &str) -> ModelListingError {
        ModelListingError {
            code,
            message: message.to_owned(),
        }
    }

    #[test]
    fn lines_list_each_valid_model_once_with_its_label_or_its_id() {
        let stdout = "id\tlabel\n\
            gemini-4-argon-high\tGemini 4 Argon (High)\n\
            claude-x\t\n\
            bad id\tSpaces are not a value\n\
            -flag\tA flag\n\
            no tab here\n\
            gemini-4-argon-high\tDuplicate\n";
        assert_eq!(
            parse_listing(ListingFormat::Lines, stdout),
            vec![
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "gemini-4-argon-high".to_owned(),
                    label: "Gemini 4 Argon (High)".to_owned(),
                    efforts: None,
                    resolved: None,
                    replaces_declared: false,
                },
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "claude-x".to_owned(),
                    label: "claude-x".to_owned(),
                    efforts: None,
                    resolved: None,
                    replaces_declared: false,
                },
            ]
        );
    }

    /// A captured `agy models` listing: the header line, then one id and one label per model, tab-separated.
    const AGY_LISTING: &str = "Fetching available models...\n\
        gemini-4-neon-high\tGemini 4 Neon (High)\n\
        gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
        gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
        gemini-4-neon-low\tGemini 4 Neon (Low)\n\
        gemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n\
        gemini-4-carbon-high\tGemini 4 Carbon (High)\n\
        gemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
        gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
        gemini-4-hydrogen-xhigh\tGemini 4 Hydrogen (XHigh)\n\
        gemini-4-hydrogen-medium\tGemini 4 Hydrogen (Medium)\n\
        gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n\
        gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
        gemini-pro-orchestrator-argon\tOrchestrator (Argon)\n\
        claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
        claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
        claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
        claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)\n\
        claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n\
        claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)\n";

    #[test]
    fn a_capture_groups_each_models_levels_under_its_name_and_keeps_the_others_apart() {
        let levels: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec();
        let grouped = group_levels_of(parse_listing(ListingFormat::Lines, AGY_LISTING), &levels);
        let rows = group_named_variants(grouped);
        let models = merge(&[], &rows, Some("gemini-"));
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-4-hydrogen",
                "gemini-pro-orchestrator-neon",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
            ]
        );
        let labels: Vec<&str> = models.iter().map(|model| model.label.as_str()).collect();
        assert_eq!(labels[0], "Gemini 4 Neon");
        assert_eq!(labels[3], "Orchestrator");
        assert_eq!(labels[4], "Claude Opus 5.5");
        let levels_of = |index: usize| -> Option<Vec<&str>> {
            models[index]
                .efforts
                .as_ref()
                .map(|list| list.iter().map(String::as_str).collect())
        };
        // The vendor's order, so the first listed level is the one a picker preselects.
        assert_eq!(levels_of(0), Some(vec!["low", "medium", "high", "xhigh"]));
        assert_eq!(levels_of(1), Some(vec!["low", "medium", "high"]));
        assert_eq!(levels_of(2), Some(vec!["low", "medium", "high", "xhigh"]));
        let default_of = |index: usize| models[index].default_effort.as_deref();
        assert_eq!(default_of(0), Some("high"));
        assert_eq!(default_of(1), Some("medium"));
        assert_eq!(default_of(2), Some("high"));
        assert_eq!(levels_of(3), Some(Vec::new()));
        assert_eq!(levels_of(4), Some(vec!["low", "medium", "high"]));
        assert!(
            models
                .iter()
                .all(|model| model.source == ModelSource::Discovered && !model.default)
        );
    }

    #[test]
    fn a_level_the_kind_does_not_declare_sorts_after_the_known_ones() {
        let declared: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec();
        let mut levels: Vec<String> = ["turbo", "xhigh", "low"].map(str::to_owned).to_vec();
        sort_by_declared(&mut levels, &declared);
        assert_eq!(levels, ["low", "xhigh", "turbo"]);
    }

    /// The Orchestrator's planners as the kind declares them (decision 0211).
    fn orchestrator_planners() -> Vec<VariantPlannerDecl> {
        [
            ("gemini-pro-orchestrator-neon", "gemini-4-neon"),
            ("gemini-pro-orchestrator", "gemini-4-carbon"),
            ("gemini-pro-orchestrator-argon", "claude-opus-5-5"),
        ]
        .map(|(variant, planner)| VariantPlannerDecl {
            variant: variant.to_owned(),
            planner: planner.to_owned(),
            note: None,
        })
        .to_vec()
    }

    /// The listed rows of `listing` after the Orchestrator's grouping and planners, as `agent.models` lists them.
    fn planned_rows(listing: &str) -> Vec<Listed> {
        let levels: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec();
        planned_variants(
            group_named_variants(group_levels_of(
                parse_listing(ListingFormat::Lines, listing),
                &levels,
            )),
            &orchestrator_planners(),
        )
    }

    #[test]
    fn a_variant_takes_its_planners_label_and_a_planner_missing_from_the_listing_leaves_it_out() {
        let rows = planned_rows(AGY_LISTING);
        let orchestrator = rows
            .iter()
            .find(|row| row.label == "Orchestrator")
            .expect("one orchestrator row");
        assert_eq!(orchestrator.id, "gemini-pro-orchestrator-neon");
        let variants: Vec<(&str, &str, Option<&str>)> = orchestrator
            .variants
            .iter()
            .map(|variant| {
                (
                    variant.id.as_str(),
                    variant.label.as_str(),
                    variant.planner.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            variants,
            [
                (
                    "gemini-pro-orchestrator-neon",
                    "Gemini 4 Neon",
                    Some("gemini-4-neon")
                ),
                (
                    "gemini-pro-orchestrator",
                    "Gemini 4 Carbon",
                    Some("gemini-4-carbon")
                ),
                (
                    "gemini-pro-orchestrator-argon",
                    "Claude Opus 5.5",
                    Some("claude-opus-5-5")
                ),
            ]
        );

        let without_opus: String = AGY_LISTING
            .lines()
            .filter(|line| !line.contains("claude-opus"))
            .collect::<Vec<_>>()
            .join("\n");
        let rows = planned_rows(&without_opus);
        let orchestrator = rows
            .iter()
            .find(|row| row.label == "Orchestrator")
            .expect("the row stays with its two planned variants");
        assert_eq!(orchestrator.variants.len(), 2);
        assert!(
            rows.iter()
                .flat_map(|row| {
                    std::iter::once(row.label.as_str())
                        .chain(row.variants.iter().map(|variant| variant.label.as_str()))
                })
                .all(|label| !label.contains("Argon")),
            "no output names the retired Argon"
        );
    }

    #[test]
    fn a_grouped_row_whose_planners_the_listing_does_not_name_is_left_out() {
        let listing = "gemini-pro-orchestrator-neon\tOrchestrator (Neon)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";
        let rows = planned_rows(listing);
        assert!(rows.iter().all(|row| row.label != "Orchestrator"));
    }

    #[test]
    fn orchestrator_variants_group_under_one_row_in_listed_order() {
        let levels: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec();
        let rows = group_named_variants(group_levels_of(
            parse_listing(ListingFormat::Lines, AGY_LISTING),
            &levels,
        ));
        let orchestrator = rows
            .iter()
            .find(|row| row.label == "Orchestrator")
            .expect("one orchestrator row");
        assert_eq!(orchestrator.id, "gemini-pro-orchestrator-neon");
        assert_eq!(orchestrator.efforts, Some(Vec::new()));
        let variants: Vec<(&str, &str)> = orchestrator
            .variants
            .iter()
            .map(|variant| (variant.id.as_str(), variant.label.as_str()))
            .collect();
        assert_eq!(
            variants,
            [
                ("gemini-pro-orchestrator-neon", "Neon"),
                ("gemini-pro-orchestrator", "Carbon"),
                ("gemini-pro-orchestrator-argon", "Argon"),
            ]
        );
        assert_eq!(
            rows.len(),
            6,
            "the variants leave the other rows as they were"
        );
    }

    #[test]
    fn a_lone_variant_label_stays_its_own_row() {
        let listing = "solo-argon\tSolo (Argon)\nclaude-opus-5-5\tClaude Opus 5.5\n";
        let rows = group_named_variants(parse_listing(ListingFormat::Lines, listing));
        let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["Solo (Argon)", "Claude Opus 5.5"]);
        assert!(rows.iter().all(|row| row.variants.is_empty()));
    }

    #[test]
    fn a_variant_whose_id_does_not_end_in_its_label_level_is_not_grouped() {
        let listing =
            "gemini-4-neon-xhigh\tGemini 4 Neon (High)\ngemini-4-neon-high\tGemini 4 Neon (High)\n";
        let levels: Vec<String> = ["high", "xhigh"].map(str::to_owned).to_vec();
        let rows = group_levels_of(parse_listing(ListingFormat::Lines, listing), &levels);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["gemini-4-neon-xhigh", "gemini-4-neon"]);
        assert_eq!(rows[0].efforts, Some(Vec::new()));
        assert_eq!(rows[1].efforts, Some(vec!["high".to_owned()]));
    }

    #[test]
    fn claude_control_lists_the_picker_rows_with_the_efforts_they_take() {
        let stdout = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\"}\n",
            "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",",
            "\"request_id\":\"massorca-model-discovery\",\"response\":{\"models\":[",
            "{\"value\":\"default\",\"displayName\":\"Default\"},",
            "{\"value\":\"opus\",\"displayName\":\"Opus\",\"resolvedModel\":\"claude-opus-5-5\",\"supportsEffort\":true,",
            "\"supportedEffortLevels\":[\"low\",\"high\",\"turbo bad\"]},",
            "{\"value\":\"haiku\",\"displayName\":\"Haiku\",\"resolvedModel\":\" \",\"supportsEffort\":false},",
            "{\"value\":\"cc-update-required-1\",\"displayName\":\"Fable 5.1 (disabled)\",\"disabled\":true},",
            "{\"value\":\"opus[1m]\",\"displayName\":\"Opus (1M context)\"}",
            "]}}}\n"
        );
        assert_eq!(
            parse_listing(ListingFormat::ClaudeControl, stdout),
            vec![
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "opus".to_owned(),
                    label: "Opus".to_owned(),
                    efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                    resolved: Some("claude-opus-5-5".to_owned()),
                    replaces_declared: false,
                },
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "haiku".to_owned(),
                    label: "Haiku".to_owned(),
                    efforts: Some(Vec::new()),
                    resolved: None,
                    replaces_declared: false,
                },
            ],
            "the default row, the disabled row and the bracketed id (not a valid option value) are skipped; a blank              resolved model is none"
        );
    }

    #[test]
    fn a_claude_error_answer_or_a_line_that_is_not_json_lists_nothing() {
        let stdout = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\"}}\n\
            control_response but not json\n";
        assert!(parse_listing(ListingFormat::ClaudeControl, stdout).is_empty());
    }

    #[test]
    fn a_resolved_model_id_reads_as_its_family_and_its_dotted_version() {
        let cases = [
            ("claude-opus-5-5", "Opus 5.5"),
            ("claude-sonnet-5-5", "Sonnet 5.5"),
            ("claude-fable-5-2", "Fable 5.2"),
            ("claude-sonnet-5", "Sonnet 5"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-opus-5-5[1m]", "Opus 5.5"),
            ("CLAUDE-OPUS-5-5", "Opus 5.5"),
        ];
        for (resolved, label) in cases {
            assert_eq!(
                versioned_label(resolved).as_deref(),
                Some(label),
                "{resolved}: a release date and a context variant are not part of the version"
            );
        }
    }

    #[test]
    fn a_resolved_model_id_of_another_shape_reads_as_nothing() {
        for resolved in [
            "",
            "opus",
            "claude-opus",
            "claude-opus-current",
            "cc-update-required-1",
            "claude-5-5",
            "claude-opus-5-x",
            "claude-opus-5--5",
            "claude-opus-1234",
            "claude-opus-20251001",
            "claude-opus-5-5[1m",
            "gpt-5.5",
            "claude-op us-5",
        ] {
            assert_eq!(versioned_label(resolved), None, "{resolved:?}");
        }
    }

    #[test]
    fn a_declared_model_the_listing_resolves_reads_as_its_versioned_label() {
        let declared = vec![
            choice("opus", "Opus", false, None),
            choice("haiku", "Haiku", false, None),
            choice("sonnet", "Sonnet", true, None),
        ];
        let listed = vec![
            Listed {
                default_effort: None,
                variants: Vec::new(),
                id: "opus".to_owned(),
                label: "Opus".to_owned(),
                efforts: None,
                resolved: Some("claude-opus-5-5".to_owned()),
                replaces_declared: false,
            },
            Listed {
                default_effort: None,
                variants: Vec::new(),
                id: "haiku".to_owned(),
                label: "Haiku".to_owned(),
                efforts: None,
                resolved: Some("claude-haiku-current".to_owned()),
                replaces_declared: false,
            },
            Listed {
                default_effort: None,
                variants: Vec::new(),
                id: "claude-opus-4-1".to_owned(),
                label: "Opus 4.1 (legacy)".to_owned(),
                efforts: None,
                resolved: Some("claude-opus-4-1".to_owned()),
                replaces_declared: false,
            },
        ];
        let labels: Vec<String> = merge(&declared, &listed, None)
            .into_iter()
            .map(|model| model.label)
            .collect();
        assert_eq!(
            labels,
            ["Opus 5.5", "Haiku", "Sonnet", "Opus 4.1 (legacy)"],
            "an unknown shape or no listing keeps the declared label; a discovered row keeps the vendor's own label"
        );
    }

    /// A recorded `list_models` answer whose picker rows are `rows`, in the shape Claude's control response takes.
    fn recorded_picker_answer(rows: &str) -> String {
        let head = r#"{"type":"control_response","response":{"subtype":"success","request_id":"massorca-model-discovery","response":{"models":["#;
        [head, rows, "]}}}\n"].concat()
    }

    /// The labels a declared `fable` alias gets from a recorded answer whose picker rows are `rows`.
    fn fable_labels(rows: &str) -> Vec<String> {
        let listed = parse_listing(ListingFormat::ClaudeControl, &recorded_picker_answer(rows));
        merge(&[choice("fable", "Fable", false, None)], &listed, None)
            .into_iter()
            .map(|model| model.label)
            .collect()
    }

    #[test]
    fn a_fable_row_whose_resolved_model_is_missing_or_unreadable_reads_its_display_version() {
        for row in [
            r#"{"value":"fable","displayName":"Fable 5.2","supportsEffort":false}"#,
            r#"{"value":"fable","displayName":"Fable 5.2","resolvedModel":"","supportsEffort":false}"#,
            r#"{"value":"fable","displayName":"Fable 5.2","resolvedModel":"claude-fable-5-2-preview","supportsEffort":false}"#,
        ] {
            assert_eq!(fable_labels(row), ["Fable 5.2"], "{row}");
        }
    }

    #[test]
    fn a_display_name_that_is_not_the_family_and_a_version_keeps_the_declared_label() {
        for row in [
            r#"{"value":"fable","displayName":"Default (recommended)"}"#,
            r#"{"value":"fable","displayName":"Opus 5.5"}"#,
            r#"{"value":"fable","displayName":"Fable 5.2 (legacy)"}"#,
            r#"{"value":"fable","displayName":"Fable"}"#,
            r#"{"value":"fable","displayName":"Fable 5.x"}"#,
        ] {
            assert_eq!(fable_labels(row), ["Fable"], "{row}");
        }
    }

    #[test]
    fn a_parseable_resolved_model_keeps_its_label_over_the_display_name() {
        let row = r#"{"value":"fable","displayName":"Fable 5.1","resolvedModel":"claude-fable-5-2","supportsEffort":false}"#;
        assert_eq!(fable_labels(row), ["Fable 5.2"]);
    }

    #[test]
    fn a_declared_alias_without_its_own_row_reads_the_newest_listed_version_of_its_family() {
        let rows = concat!(
            r#"{"value":"opus","displayName":"Opus","resolvedModel":"claude-opus-5-5","supportsEffort":false},"#,
            r#"{"value":"sonnet","displayName":"Sonnet","resolvedModel":"claude-sonnet-5-5","supportsEffort":false},"#,
            r#"{"value":"claude-fable-5-1","displayName":"Fable 5.1","supportsEffort":false},"#,
            r#"{"value":"claude-fable-5-2","displayName":"Fable 5.2","supportsEffort":false},"#,
            r#"{"value":"claude-fable-5-2-preview","displayName":"Fable 5.2 preview","supportsEffort":false}"#,
        );
        let listed = parse_listing(ListingFormat::ClaudeControl, &recorded_picker_answer(rows));
        let labels: Vec<(String, String)> = merge(
            &[
                choice("fable", "Fable", false, None),
                choice("opus", "Opus", false, None),
                choice("sonnet", "Sonnet", true, None),
            ],
            &listed,
            None,
        )
        .into_iter()
        .take(3)
        .map(|model| (model.id, model.label))
        .collect();
        assert_eq!(
            labels,
            [
                ("fable".to_owned(), "Fable 5.2".to_owned()),
                ("opus".to_owned(), "Opus 5.5".to_owned()),
                ("sonnet".to_owned(), "Sonnet 5.5".to_owned()),
            ]
        );
        assert_eq!(
            fable_labels(r#"{"value":"claude-fable-5-1","displayName":"Fable 5.1"}"#)[0],
            "Fable 5.1"
        );
        assert_eq!(
            fable_labels(""),
            ["Fable"],
            "no family version listed: the bare label stands"
        );
    }

    #[test]
    fn the_kinds_choices_take_the_versioned_label_of_the_last_listing() {
        let mut choices = vec![
            KindModelChoice {
                default_effort: None,
                variants: Vec::new(),
                id: "opus".to_owned(),
                label: "Opus".to_owned(),
                default: false,
                efforts: None,
                fast: true,
            },
            KindModelChoice {
                default_effort: None,
                variants: Vec::new(),
                id: "sonnet".to_owned(),
                label: "Sonnet".to_owned(),
                default: true,
                efforts: None,
                fast: false,
            },
        ];
        let listed = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "opus".to_owned(),
            label: "Opus".to_owned(),
            efforts: None,
            resolved: Some("claude-opus-5-5".to_owned()),
            replaces_declared: false,
        }];
        version_choices(&mut choices, &listed);
        let labels: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
        assert_eq!(labels, ["Opus 5.5", "Sonnet"]);
        assert!(
            choices[0].fast && choices[1].default,
            "only the label changes"
        );
    }

    fn listed_id(id: &str) -> Listed {
        Listed {
            default_effort: None,
            variants: Vec::new(),
            id: id.to_owned(),
            label: id.to_owned(),
            efforts: None,
            resolved: None,
            replaces_declared: false,
        }
    }

    fn order_of(models: &[AgentModel]) -> Vec<&str> {
        models.iter().map(|model| model.id.as_str()).collect()
    }

    #[test]
    fn each_declared_family_comes_first_at_its_newest_stable_version() {
        let declared = [
            choice("gpt-6.2-astra", "GPT-6.2 Astra", false, None),
            choice("gpt-6.2-sol", "GPT-6.2 Sol", false, None),
            choice("gpt-6.1-terra", "GPT-6.1 Terra", false, None),
            choice("gpt-6-luna", "GPT-6 Luna", false, None),
        ];
        let listed: Vec<Listed> = [
            "gpt-6.3-sol-preview",
            "gpt-6.2-sol-2026-11-01",
            "gpt-6.1-sol",
            "gpt-6.4-terra",
            "gpt-7-nova",
        ]
        .map(listed_id)
        .to_vec();
        let models = merge(&declared, &listed, None);
        assert_eq!(
            order_of(&models),
            [
                "gpt-6.2-astra",
                "gpt-6.2-sol",
                "gpt-6.4-terra",
                "gpt-6-luna",
                "gpt-6.1-terra",
                "gpt-6.3-sol-preview",
                "gpt-6.2-sol-2026-11-01",
                "gpt-6.1-sol",
                "gpt-7-nova",
            ],
            "a preview or a dated id never outranks a stable one of its family, and an unknown family follows the featured rows"
        );
    }

    #[test]
    fn claudes_declared_aliases_stay_featured_and_its_listed_versions_follow() {
        let declared = [
            choice("fable", "Fable", false, None),
            choice("opus", "Opus", false, None),
            choice("sonnet", "Sonnet", true, None),
            choice("haiku", "Haiku", false, Some(&[])),
        ];
        let listed: Vec<Listed> = [
            "claude-opus-4-1",
            "opus",
            "claude-sonnet-4-5",
            "claude-haiku-4-5-20251001",
            "claude-fable-5-2",
        ]
        .map(listed_id)
        .to_vec();
        let models = merge(&declared, &listed, None);
        assert_eq!(
            order_of(&models),
            [
                "fable",
                "opus",
                "sonnet",
                "haiku",
                "claude-opus-4-1",
                "claude-sonnet-4-5",
                "claude-haiku-4-5-20251001",
                "claude-fable-5-2",
            ],
            "an alias names its family's current model, so the declared rows stay featured"
        );
    }

    #[test]
    fn a_listing_that_replaces_the_declaration_gives_a_declared_model_its_levels_and_label() {
        let declared = [choice(
            "gpt-6.2-sol",
            "GPT-6.2 Sol",
            false,
            Some(&["minimal", "low", "medium", "high", "xhigh", "max", "ultra"]),
        )];
        let listed = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6.2-sol".to_owned(),
            label: "GPT-6.2 Sol (listed)".to_owned(),
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            resolved: None,
            replaces_declared: true,
        }];
        let models = merge(&declared, &listed, None);
        assert_eq!(models[0].label, "GPT-6.2 Sol (listed)");
        assert_eq!(
            models[0].efforts,
            Some(vec!["low".to_owned(), "high".to_owned()]),
            "the levels the listing names replace the declared ones for that model"
        );
        assert_eq!(models[0].source, ModelSource::Declared);
    }

    #[test]
    fn the_kinds_choices_take_the_levels_and_label_of_a_listing_that_replaces_them() {
        let mut choices = vec![KindModelChoice {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6.2-sol".to_owned(),
            label: "GPT-6.2 Sol".to_owned(),
            default: false,
            efforts: Some(vec![
                "low".to_owned(),
                "high".to_owned(),
                "ultra".to_owned(),
            ]),
            fast: false,
        }];
        let listed = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6.2-sol".to_owned(),
            label: "GPT-6.2 Sol (listed)".to_owned(),
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            resolved: None,
            replaces_declared: true,
        }];
        version_choices(&mut choices, &listed);
        assert_eq!(choices[0].label, "GPT-6.2 Sol (listed)");
        assert_eq!(
            choices[0].efforts,
            Some(vec!["low".to_owned(), "high".to_owned()])
        );
    }

    #[test]
    fn declared_values_stand_where_the_listing_does_not_replace_them() {
        let declared = [choice("sonnet", "Sonnet", true, Some(&["low", "high"]))];
        let declared_levels = Some(vec!["low".to_owned(), "high".to_owned()]);
        // A listing that does not replace the declaration (Claude's) keeps the declared label and levels.
        let not_replacing = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "sonnet".to_owned(),
            label: "Default (recommended)".to_owned(),
            efforts: Some(vec!["max".to_owned()]),
            resolved: None,
            replaces_declared: false,
        }];
        let models = merge(&declared, &not_replacing, None);
        assert_eq!(models[0].label, "Sonnet");
        assert_eq!(models[0].efforts, declared_levels);
        // A replacing listing that names no levels for the model leaves the declared levels in place.
        let no_levels = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "sonnet".to_owned(),
            label: "Sonnet (listed)".to_owned(),
            efforts: None,
            resolved: None,
            replaces_declared: true,
        }];
        let models = merge(&declared, &no_levels, None);
        assert_eq!(models[0].efforts, declared_levels);
        // A listing that names other models only leaves the declared model as it is.
        let other = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "haiku".to_owned(),
            label: "Haiku".to_owned(),
            efforts: Some(vec!["max".to_owned()]),
            resolved: None,
            replaces_declared: true,
        }];
        let models = merge(&declared, &other, None);
        assert_eq!(models[0].label, "Sonnet");
        assert_eq!(models[0].efforts, declared_levels);
    }

    #[test]
    fn a_listed_level_the_declaration_does_not_accept_for_the_model_is_not_offered() {
        let declared = [choice(
            "gpt-6-luna",
            "GPT-6 Luna",
            false,
            Some(&["low", "medium", "high", "xhigh", "max"]),
        )];
        let listed = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6-luna".to_owned(),
            label: "GPT-6 Luna".to_owned(),
            efforts: Some(vec!["low".to_owned(), "ultra".to_owned()]),
            resolved: None,
            replaces_declared: true,
        }];
        let models = merge(&declared, &listed, None);
        assert_eq!(
            models[0].efforts,
            Some(vec!["low".to_owned()]),
            "ultra is not offered for luna: a start would refuse it"
        );
        let mut choices = vec![KindModelChoice {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6-luna".to_owned(),
            label: "GPT-6 Luna".to_owned(),
            default: false,
            efforts: Some(vec!["low".to_owned(), "max".to_owned()]),
            fast: false,
        }];
        version_choices(&mut choices, &listed);
        assert_eq!(choices[0].efforts, Some(vec!["low".to_owned()]));
    }

    #[test]
    fn a_listed_label_is_printable_and_reads_in_one_form() {
        assert_eq!(clean_label("GPT-6.2-Sol", "gpt-6.2-sol"), "GPT-6.2 Sol");
        assert_eq!(clean_label("GPT-6-Astra", "gpt-6-astra"), "GPT-6 Astra");
        assert_eq!(
            clean_label("GPT-6.1 Terra", "gpt-6.1-terra"),
            "GPT-6.1 Terra"
        );
        assert_eq!(
            clean_label("GPT-6.2-Sol\u{1b}[31m \u{202e}X\u{7}", "gpt-6.2-sol"),
            "GPT-6.2 Sol X",
            "escape sequences, bidi overrides and control characters are removed"
        );
        let long = "x".repeat(200);
        assert_eq!(clean_label(&long, "id").chars().count(), MAX_LABEL_CHARS);
        assert_eq!(clean_label("\u{1b}[0m\u{7}", "gpt-6-luna"), "gpt-6-luna");
    }

    #[test]
    fn a_listed_effort_the_kind_does_not_declare_is_not_offered() {
        let codex = KindDecl::from_json(include_str!("../kinds/codex.json")).expect("codex parses");
        let listed = vec![Listed {
            default_effort: None,
            variants: Vec::new(),
            id: "gpt-6.3-sol".to_owned(),
            label: "GPT-6.3 Sol".to_owned(),
            efforts: Some(vec!["none".to_owned(), "low".to_owned(), "high".to_owned()]),
            resolved: None,
            replaces_declared: false,
        }];
        let kept = within_declared_levels(listed, &codex);
        assert_eq!(
            kept[0].efforts,
            Some(vec!["low".to_owned(), "high".to_owned()]),
            "a level a run would be refused for is not offered"
        );
    }

    #[test]
    fn merge_keeps_the_declared_rows_and_adds_only_the_models_the_declaration_does_not_name() {
        let declared = vec![
            choice("opus", "Opus", false, None),
            choice("sonnet", "Sonnet", true, Some(&["low"])),
            choice("haiku", "Haiku", false, Some(&[])),
        ];
        let listed = vec![
            Listed {
                default_effort: None,
                variants: Vec::new(),
                id: "sonnet".to_owned(),
                label: "Sonnet (listed)".to_owned(),
                efforts: Some(vec!["high".to_owned()]),
                resolved: None,
                replaces_declared: false,
            },
            Listed {
                default_effort: None,
                variants: Vec::new(),
                id: "opus-new".to_owned(),
                label: "Opus New".to_owned(),
                efforts: None,
                resolved: None,
                replaces_declared: false,
            },
        ];
        let models = merge(&declared, &listed, None);
        let shape: Vec<(&str, ModelSource, bool)> = models
            .iter()
            .map(|model| (model.id.as_str(), model.source, model.default))
            .collect();
        assert_eq!(
            shape,
            [
                ("opus", ModelSource::Declared, false),
                ("sonnet", ModelSource::Declared, true),
                ("haiku", ModelSource::Declared, false),
                ("opus-new", ModelSource::Discovered, false),
            ]
        );
        assert_eq!(models[1].label, "Sonnet");
        assert_eq!(models[1].efforts, Some(vec!["low".to_owned()]));
    }

    #[test]
    fn codex_app_server_uses_only_discovered_models_when_listing_is_non_empty() {
        let declared = vec![
            choice("gpt-6.3-astra", "GPT-6.3 Astra", false, None),
            choice("gpt-6.2-sol", "GPT-6.2 Sol", false, None),
        ];
        let live_entry = Entry {
            listed: Some(Fetched {
                at_ms: 1_000,
                models: vec![
                    Listed {
                        id: "gpt-6.2-astra".to_owned(),
                        label: "GPT-6.2 Astra".to_owned(),
                        efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                        resolved: None,
                        replaces_declared: false,
                        variants: Vec::new(),
                        default_effort: None,
                    },
                    Listed {
                        id: "gpt-6.1-sol".to_owned(),
                        label: "GPT-6.1 Sol".to_owned(),
                        efforts: Some(vec!["low".to_owned(), "medium".to_owned()]),
                        resolved: None,
                        replaces_declared: false,
                        variants: Vec::new(),
                        default_effort: None,
                    },
                ],
            }),
            failed: None,
            stamp: None,
        };
        let codex_live = view_for_format(
            ListingFormat::CodexAppServer,
            &declared,
            Some(&live_entry),
            None,
        );
        let live_ids: Vec<&str> = codex_live.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(live_ids, ["gpt-6.2-astra", "gpt-6.1-sol"]);

        // Empty or failed discovery falls back to declared models.
        let empty_entry = Entry {
            listed: Some(Fetched {
                at_ms: 1_000,
                models: Vec::new(),
            }),
            failed: None,
            stamp: None,
        };
        let codex_fallback = view_for_format(
            ListingFormat::CodexAppServer,
            &declared,
            Some(&empty_entry),
            None,
        );
        let fallback_ids: Vec<&str> = codex_fallback
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(fallback_ids, ["gpt-6.3-astra", "gpt-6.2-sol"]);

        // Non-CodexAppServer formats keep declared + discovered merged together.
        let claude_view = view_for_format(
            ListingFormat::ClaudeControl,
            &declared,
            Some(&live_entry),
            None,
        );
        let merged_ids: Vec<&str> = claude_view.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            merged_ids,
            [
                "gpt-6.3-astra",
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6.1-sol"
            ]
        );
    }

    #[test]
    fn a_listing_is_served_until_it_is_stale_and_no_account_answers_for_another() {
        let cache = ModelCache::default();
        cache.record_listing(key("claude", Some("a")), 1_000, listed("opus-a"));
        let hit = cache
            .fresh(&key("claude", Some("a")), 1_000 + LISTING_FRESH_MS - 1)
            .expect("a listing inside its window is served");
        assert_eq!(
            hit.listed.map(|listing| listing.models[0].id.clone()),
            Some("opus-a".to_owned())
        );
        assert!(
            cache
                .fresh(&key("claude", Some("a")), 1_000 + LISTING_FRESH_MS)
                .is_none(),
            "at the end of its window the vendor CLI is asked again"
        );
        assert!(cache.fresh(&key("claude", Some("b")), 1_001).is_none());
        assert!(cache.fresh(&key("claude", None), 1_001).is_none());
    }

    #[test]
    fn a_refresh_replaces_the_listing_and_a_failure_keeps_the_last_answer() {
        let cache = ModelCache::default();
        let usual = key("claude", None);
        cache.record_listing(usual.clone(), 0, listed("old"));
        cache.record_failure(
            usual.clone(),
            5_000,
            failure(ModelListingFailure::TimedOut, "late"),
        );
        let entry = cache
            .fresh(&usual, 5_001)
            .expect("a fresh failure is served");
        assert_eq!(
            entry.failed.map(|failed| failed.error.code),
            Some(ModelListingFailure::TimedOut)
        );
        assert_eq!(
            entry.listed.map(|listing| listing.models[0].id.clone()),
            Some("old".to_owned()),
            "the earlier answer rides along with the failure"
        );
        assert!(
            cache.fresh(&usual, 5_000 + FAILURE_FRESH_MS).is_none(),
            "a stale failure is asked again"
        );
        cache.record_listing(usual.clone(), 40_000, listed("new"));
        let entry = cache.fresh(&usual, 40_001).expect("a new listing is fresh");
        assert!(entry.failed.is_none(), "a listing clears the failure");
        assert_eq!(
            entry.listed.map(|listing| listing.models[0].id.clone()),
            Some("new".to_owned())
        );
    }

    #[test]
    fn a_failed_listing_with_no_answer_is_held_for_the_short_window_only() {
        let cache = ModelCache::default();
        let k = key("antigravity", None);
        cache.record_failure(
            k.clone(),
            0,
            failure(ModelListingFailure::CliMissing, "gone"),
        );
        assert!(cache.fresh(&k, FAILURE_FRESH_MS - 1).is_some());
        assert!(cache.fresh(&k, FAILURE_FRESH_MS).is_none());
        assert!(cache.get(&k).is_some(), "get reads an entry however old");
    }

    #[test]
    fn the_view_carries_the_fetch_time_and_the_latest_failure_beside_the_models() {
        let declared = [choice("sonnet", "Sonnet", true, None)];
        let nothing = view(&declared, None, None);
        assert_eq!(nothing.models.len(), 1);
        assert_eq!((nothing.fetched_at_ms, nothing.error), (None, None));

        let entry = Entry {
            listed: Some(Fetched {
                at_ms: 7,
                models: listed("opus-x"),
            }),
            failed: Some(Failed {
                at_ms: 9,
                error: failure(ModelListingFailure::Failed, "exit 2"),
            }),
            stamp: None,
        };
        let shown = view(&declared, Some(&entry), None);
        assert_eq!(shown.fetched_at_ms, Some(7));
        assert_eq!(
            shown.error.map(|error| error.code),
            Some(ModelListingFailure::Failed)
        );
        let ids: Vec<&str> = shown.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["sonnet", "opus-x"]);
    }

    #[test]
    fn an_account_change_drops_its_own_answer_and_the_default_ones_and_no_other() {
        let cache = ModelCache::default();
        let alpha = key("claude", Some("alpha"));
        let beta = key("claude", Some("beta"));
        let usual = key("claude", None);
        let other_kind = key("codex", Some("alpha"));
        for listing_key in [&alpha, &beta, &usual, &other_kind] {
            cache.record_listing(listing_key.clone(), 1_000, listed("opus"));
        }

        cache.invalidate_account("claude", "alpha");
        assert!(
            cache.get(&alpha).is_none(),
            "signed in, imported or removed: its answer goes"
        );
        assert!(cache.get(&beta).is_some() && cache.get(&usual).is_some());

        cache.invalidate_defaults("claude", Some("beta"), Some("gamma"));
        assert!(
            cache.get(&usual).is_none(),
            "the no-account answer goes when the active account moves"
        );
        assert!(
            cache.get(&beta).is_none(),
            "the previous active account's answer goes"
        );
        assert!(
            cache.get(&other_kind).is_some(),
            "another kind keeps its answers"
        );

        cache.record_listing(beta.clone(), 2_000, listed("opus"));
        cache.invalidate_kind("claude");
        assert!(
            cache.get(&beta).is_none(),
            "a removed package takes every answer of its kind"
        );
        assert!(cache.get(&other_kind).is_some());
    }

    #[test]
    fn a_listing_invalidated_while_it_runs_answers_its_callers_but_caches_nothing() {
        let cache = ModelCache::default();
        let alpha = key("claude", Some("alpha"));
        let Claim::Lead(leader) = cache.claim(&alpha, 1_000, false) else {
            panic!("the first call leads the listing");
        };
        cache.invalidate_account("claude", "alpha");
        let answer = leader.finish(Ok(listed("opus")));
        assert_eq!(
            answer.listed.map(|listing| listing.models[0].id.clone()),
            Some("opus".to_owned())
        );
        assert!(
            cache.get(&alpha).is_none(),
            "the answer of a superseded listing is not cached"
        );
        assert!(
            matches!(cache.claim(&alpha, 1_001, false), Claim::Lead(_)),
            "the next call lists again"
        );
    }

    #[test]
    fn concurrent_first_requests_share_the_listing_that_is_running() {
        let cache = ModelCache::default();
        let alpha = key("claude", Some("alpha"));
        let Claim::Lead(leader) = cache.claim(&alpha, 1_000, false) else {
            panic!("the first call leads the listing");
        };
        let (joined, joined_rx) = mpsc::channel();
        let answer = thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                let Claim::Waiting(running) = cache.claim(&alpha, 1_001, false) else {
                    panic!("a call during the listing waits for it");
                };
                joined.send(()).expect("the test is listening");
                running.wait()
            });
            joined_rx.recv().expect("the waiter joined");
            leader.finish(Ok(listed("opus")));
            waiter.join().expect("the waiter finished")
        });
        assert_eq!(
            answer.listed.map(|listing| listing.models[0].id.clone()),
            Some("opus".to_owned())
        );
        assert!(
            matches!(cache.claim(&alpha, 1_002, false), Claim::Fresh(_)),
            "the shared answer is cached for the next call"
        );
    }

    #[test]
    fn a_listing_its_leader_abandons_answers_its_waiters_with_a_failure() {
        let cache = ModelCache::default();
        let alpha = key("claude", Some("alpha"));
        let Claim::Lead(leader) = cache.claim(&alpha, 1_000, false) else {
            panic!("the first call leads the listing");
        };
        let (joined, joined_rx) = mpsc::channel();
        let answer = thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                let Claim::Waiting(running) = cache.claim(&alpha, 1_001, false) else {
                    panic!("a call during the listing waits for it");
                };
                joined.send(()).expect("the test is listening");
                running.wait()
            });
            joined_rx.recv().expect("the waiter joined");
            drop(leader);
            waiter.join().expect("the waiter finished")
        });
        assert_eq!(
            answer.failed.map(|failed| failed.error.code),
            Some(ModelListingFailure::Failed)
        );
    }

    #[test]
    fn a_refresh_lists_again_even_while_the_answer_is_fresh() {
        let cache = ModelCache::default();
        let alpha = key("claude", Some("alpha"));
        cache.record_listing(alpha.clone(), 1_000, listed("opus"));
        assert!(matches!(cache.claim(&alpha, 1_001, false), Claim::Fresh(_)));
        let Claim::Lead(leader) = cache.claim(&alpha, 1_001, true) else {
            panic!("a refresh runs the listing again");
        };
        leader.finish(Ok(listed("sonnet")));
        assert_eq!(
            cache
                .get(&alpha)
                .and_then(|entry| entry.listed)
                .map(|listing| listing.models[0].id.clone()),
            Some("sonnet".to_owned())
        );
    }

    #[test]
    fn a_background_listing_starts_once_and_its_guard_ends_it_even_when_its_thread_panics() {
        let cache = Arc::new(ModelCache::default());
        let key = key("claude", Some("account-a"));
        let listing = cache
            .start_background(&key, 1_000)
            .expect("the first one starts");
        assert!(
            cache.start_background(&key, 1_000).is_none(),
            "no second one starts while the first has not ended"
        );
        let ended = thread::spawn(move || {
            let _listing = listing;
            panic!("the background listing panicked");
        })
        .join();
        assert!(ended.is_err(), "the thread panicked");
        assert!(
            cache.start_background(&key, 1_000).is_some(),
            "the panic ended the mark, so the next call may start one"
        );
    }

    #[test]
    fn a_refused_background_listing_is_not_started_again_until_the_failure_window_ends() {
        let cache = Arc::new(ModelCache::default());
        let key = key("claude", Some("account-a"));
        let listing = cache
            .start_background(&key, 1_000)
            .expect("the first attempt starts");
        listing.refused(1_000);
        drop(listing);
        assert!(
            cache
                .start_background(&key, 1_000 + FAILURE_FRESH_MS - 1)
                .is_none(),
            "a second call inside the window starts no attempt"
        );
        assert!(
            cache.get(&key).is_none(),
            "a refusal is never cached as an answer"
        );
        assert!(
            cache
                .start_background(&key, 1_000 + FAILURE_FRESH_MS)
                .is_some(),
            "the window has ended"
        );

        let listing = cache.start_background(&key, 50_000).expect("an attempt");
        listing.refused(50_000);
        drop(listing);
        cache.invalidate(&key);
        assert!(
            cache.start_background(&key, 50_000).is_some(),
            "an account change drops the refusal"
        );
    }

    fn program_stamp(name: &str, len: u64, modified_ms: u64) -> ProgramStamp {
        ProgramStamp {
            path: PathBuf::from(name),
            len,
            modified_ms,
        }
    }

    #[test]
    fn pi_table_answer_is_served_for_its_program_stamp_only() {
        let cache = ModelCache::default();
        let usual = key("gentle-shell", None);
        let first = program_stamp("gentle-shell", 10, 1_000);
        let Claim::Lead(leader) = cache.claim_stamped(&usual, Some(&first), 5) else {
            panic!("the first request runs the listing");
        };
        leader.finish(Ok(listed("nan/glm5.3")));
        let hour = 60 * 60 * 1000;
        match cache.claim_stamped(&usual, Some(&first), hour) {
            Claim::Fresh(entry) => assert_eq!(
                entry.listed.map(|listing| listing.models[0].id.clone()),
                Some("nan/glm5.3".to_owned()),
                "the same program is answered from the cache, however old the answer is"
            ),
            other => panic!("the same program is not run again: {other:?}"),
        }
        let grown = program_stamp("gentle-shell", 11, 1_000);
        assert!(
            matches!(
                cache.claim_stamped(&usual, Some(&grown), hour),
                Claim::Lead(_)
            ),
            "a program that changed runs again"
        );
    }

    #[test]
    fn pi_table_failure_is_kept_for_its_program_stamp() {
        let cache = ModelCache::default();
        let usual = key("gentle-shell", None);
        let first = program_stamp("gentle-shell", 10, 1_000);
        let Claim::Lead(leader) = cache.claim_stamped(&usual, Some(&first), 5) else {
            panic!("the first request runs the listing");
        };
        leader.finish(Err(failure(
            ModelListingFailure::Failed,
            "the output has no model table",
        )));
        match cache.claim_stamped(&usual, Some(&first), 60 * 60 * 1000) {
            Claim::Fresh(entry) => assert_eq!(
                entry.failed.map(|failed| failed.error.code),
                Some(ModelListingFailure::Failed),
                "a failed run is the answer for its program until the program changes"
            ),
            other => panic!("a failed run is not run again for its program: {other:?}"),
        }
    }

    #[test]
    fn pi_table_program_stamp_follows_the_file_size_and_modified_time() {
        use std::{fs, time::SystemTime};
        let folder = tempfile::tempdir().expect("a temporary folder");
        let program = folder.path().join("gentle-shell-program");
        fs::write(&program, b"one").expect("the program file");
        let first = ProgramStamp::of(&program).expect("a readable program has a stamp");
        assert_eq!(
            ProgramStamp::of(&program),
            Some(first.clone()),
            "reading it again gives the same stamp"
        );
        fs::write(&program, b"three").expect("the program grows");
        let grown = ProgramStamp::of(&program).expect("a stamp after the program grew");
        assert_ne!(grown, first, "a new size is a new program");
        let file = fs::File::options()
            .write(true)
            .open(&program)
            .expect("the program file");
        file.set_modified(SystemTime::now() + Duration::from_secs(3600))
            .expect("a new modified time");
        assert_ne!(
            ProgramStamp::of(&program),
            Some(grown),
            "a new modified time is a new program"
        );
        assert_eq!(
            ProgramStamp::of(&folder.path().join("missing")),
            None,
            "a missing program has no stamp"
        );
    }

    #[test]
    fn the_listing_time_limit_is_read_in_milliseconds_and_defaults_otherwise() {
        assert_eq!(
            listing_timeout_from(Some("500")),
            Duration::from_millis(500)
        );
        assert_eq!(
            listing_timeout_from(Some(" 250 ")),
            Duration::from_millis(250)
        );
        assert_eq!(listing_timeout_from(Some("0")), LISTING_TIMEOUT);
        assert_eq!(listing_timeout_from(Some("soon")), LISTING_TIMEOUT);
        assert_eq!(listing_timeout_from(None), LISTING_TIMEOUT);
    }

    #[test]
    fn the_on_demand_listing_time_limit_is_two_minutes_unless_a_test_sets_it() {
        assert_eq!(ON_DEMAND_LISTING_TIMEOUT, Duration::from_secs(120));
        assert_eq!(
            on_demand_listing_timeout_from(None),
            ON_DEMAND_LISTING_TIMEOUT
        );
        assert_eq!(
            on_demand_listing_timeout_from(Some("0")),
            ON_DEMAND_LISTING_TIMEOUT
        );
        assert_eq!(
            on_demand_listing_timeout_from(Some("soon")),
            ON_DEMAND_LISTING_TIMEOUT
        );
        assert_eq!(
            on_demand_listing_timeout_from(Some(" 250 ")),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn a_pi_table_listing_is_kept_on_disk_and_read_back_for_its_program_version() {
        let profile = tempfile::tempdir().expect("a profile");
        let usual = key("gentle-shell", None);
        let first = program_stamp("gentle-shell", 10, 1_000);
        let cache = ModelCache::in_profile(profile.path().to_path_buf());
        let Claim::Lead(leader) = cache.claim_stamped(&usual, Some(&first), 5) else {
            panic!("the first request runs the listing");
        };
        leader.finish(Ok(listed("nan/glm5.3")));

        let restarted = ModelCache::in_profile(profile.path().to_path_buf());
        match restarted.claim_stamped(&usual, Some(&first), 60 * 60 * 1000) {
            Claim::Fresh(entry) => assert_eq!(
                entry.listed.map(|fetched| fetched.models),
                Some(listed("nan/glm5.3")),
                "a restarted cache answers from the listing on disk"
            ),
            other => panic!("a listing kept on disk is not run again for its version: {other:?}"),
        }
        let newer = program_stamp("gentle-shell", 11, 1_000);
        assert!(
            matches!(
                restarted.claim_stamped(&usual, Some(&newer), 60 * 60 * 1000),
                Claim::Lead(_)
            ),
            "a new program version runs the listing once more"
        );
    }

    #[test]
    fn a_failed_run_keeps_the_last_good_list_kept_on_disk() {
        let profile = tempfile::tempdir().expect("a profile");
        let usual = key("gentle-shell", None);
        let first = program_stamp("gentle-shell", 10, 1_000);
        let cache = ModelCache::in_profile(profile.path().to_path_buf());
        let Claim::Lead(leader) = cache.claim_stamped(&usual, Some(&first), 5) else {
            panic!("the first request runs the listing");
        };
        leader.finish(Ok(listed("nan/glm5.3")));

        let restarted = ModelCache::in_profile(profile.path().to_path_buf());
        let newer = program_stamp("gentle-shell", 11, 2_000);
        let Claim::Lead(leader) = restarted.claim_stamped(&usual, Some(&newer), 10) else {
            panic!("a new program version runs the listing");
        };
        let entry = leader.finish(Err(failure(
            ModelListingFailure::TimedOut,
            "the vendor CLI did not list its models in time",
        )));
        assert_eq!(
            entry.listed.map(|fetched| fetched.models),
            Some(listed("nan/glm5.3")),
            "the last good list stays with the failure"
        );
        assert_eq!(
            entry.failed.map(|failed| failed.error.code),
            Some(ModelListingFailure::TimedOut)
        );
    }

    #[test]
    fn a_listing_that_was_dropped_is_not_read_back_from_disk() {
        let profile = tempfile::tempdir().expect("a profile");
        let usual = key("gentle-shell", None);
        let first = program_stamp("gentle-shell", 10, 1_000);
        let cache = ModelCache::in_profile(profile.path().to_path_buf());
        let Claim::Lead(leader) = cache.claim_stamped(&usual, Some(&first), 5) else {
            panic!("the first request runs the listing");
        };
        leader.finish(Ok(listed("nan/glm5.3")));

        let restarted = ModelCache::in_profile(profile.path().to_path_buf());
        restarted.invalidate(&usual);
        assert!(
            matches!(
                restarted.claim_stamped(&usual, Some(&first), 10),
                Claim::Lead(_)
            ),
            "a dropped listing runs again, whatever its file says"
        );
    }

    fn write_listing_script(dir: &Path, stem: &str, model_id: &str, model_label: &str) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join(format!("{stem}.cmd"));
            let body = format!("@echo off\r\necho {model_id}\t{model_label}\r\n");
            std::fs::write(&path, body).expect("write listing script");
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(stem);
            let body = format!("#!/bin/sh\nprintf '%s\\t%s\\n' '{model_id}' '{model_label}'\n");
            std::fs::write(&path, body).expect("write listing script");
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
            path
        }
    }

    #[test]
    fn agent_models_uses_vendor_search_and_standing_program_settings() {
        use std::ffi::OsString;
        use std::sync::Arc;

        use massorca_protocol::methods::agents::KindSettingsSetParams;
        use serde_json::json;

        use crate::packages::{KindPackages, PackageKind, PackageState};
        use crate::resolve::{SearchEnv, VendorSearch};
        use crate::sessions::tests::service_searching;

        struct DiscoverKind;
        impl KindPackages for DiscoverKind {
            fn kinds(&self) -> Vec<PackageKind> {
                vec![PackageKind {
                    kind_id: "discover-only".to_owned(),
                    package_id: "ext.discover-only".to_owned(),
                    version: "1.0.0".to_owned(),
                    state: PackageState::Enabled,
                    description: None,
                    decl: Ok(json!({
                        "id": "discover-only",
                        "name": "Discover Only",
                        "program": ["massorca-test-vendor-listing"],
                        "resume": ["--resume", "{ref}"],
                        "model": {
                            "flag": "--model",
                            "choices": [],
                            "discover": {
                                "args": ["models"],
                                "format": "lines"
                            }
                        }
                    })
                    .to_string()),
                }]
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("user-bin");
        let empty_dir = dir.path().join("empty-bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&empty_dir).unwrap();
        let _script = write_listing_script(
            &bin_dir,
            "massorca-test-vendor-listing",
            "gemini-4-neon",
            "Gemini 4 Neon",
        );
        let override_dir = dir.path().join("override-bin");
        std::fs::create_dir_all(&override_dir).unwrap();
        let override_script = write_listing_script(
            &override_dir,
            "custom-listing",
            "override-model",
            "Override Model",
        );

        let pathext = cfg!(windows).then(|| ".COM;.EXE;.BAT;.CMD".to_owned());
        let empty_env = SearchEnv {
            path: Some(OsString::from(empty_dir.as_os_str())),
            pathext: pathext.clone(),
        };
        let vendor_env = SearchEnv {
            path: Some(OsString::from(bin_dir.as_os_str())),
            pathext,
        };

        // Without the bin dir in VendorSearch (even if process PATH were different), the CLI is missing.
        let (missing_agents, _, _profile_a) = service_searching(
            Arc::new(DiscoverKind),
            VendorSearch::fixed(empty_env.clone()),
        );
        let missing = missing_agents
            .agent_models("discover-only", None, false)
            .expect("returns listing status");
        assert!(missing.models.is_empty());
        assert_eq!(
            missing.error.as_ref().map(|err| err.code),
            Some(ModelListingFailure::CliMissing)
        );

        // When VendorSearch resolves the binary (as User Path does on Windows), models are discovered.
        let (vendor_agents, _, _profile_b) =
            service_searching(Arc::new(DiscoverKind), VendorSearch::fixed(vendor_env));
        let listed = vendor_agents
            .agent_models("discover-only", None, false)
            .expect("discovers models via VendorSearch");
        assert_eq!(listed.error, None);
        assert_eq!(
            listed
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini-4-neon"]
        );

        // Standing `program` launch settings override the declared program even when VendorSearch lacks it.
        let (override_agents, _, _profile_c) =
            service_searching(Arc::new(DiscoverKind), VendorSearch::fixed(empty_env));
        override_agents
            .set_kind_settings(&KindSettingsSetParams {
                kind: "discover-only".to_owned(),
                program: Some(override_script.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .expect("save standing program override");
        let overridden = override_agents
            .agent_models("discover-only", None, true)
            .expect("discovers models via standing program override");
        assert_eq!(overridden.error, None);
        assert_eq!(
            overridden
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["override-model"]
        );
    }

    fn write_delayed_listing_script(
        dir: &Path,
        stem: &str,
        delay_secs: u64,
        model_id: &str,
        model_label: &str,
    ) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join(format!("{stem}.cmd"));
            let delay = if delay_secs > 0 {
                format!("ping -n {} 127.0.0.1 >nul\r\n", delay_secs + 1)
            } else {
                String::new()
            };
            let body = format!("@echo off\r\n{delay}echo {model_id}\t{model_label}\r\n");
            std::fs::write(&path, body).expect("write delayed listing script");
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(stem);
            let delay = if delay_secs > 0 {
                format!("sleep {delay_secs}\n")
            } else {
                String::new()
            };
            let body =
                format!("#!/bin/sh\n{delay}printf '%s\\t%s\\n' '{model_id}' '{model_label}'\n");
            std::fs::write(&path, body).expect("write delayed listing script");
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
            path
        }
    }

    fn test_search_env(bin_dir: &Path) -> crate::resolve::SearchEnv {
        crate::resolve::SearchEnv {
            path: Some(bin_dir.as_os_str().to_os_string()),
            pathext: cfg!(windows).then(|| ".COM;.EXE;.BAT;.CMD".to_owned()),
        }
    }

    #[test]
    fn a_slow_listing_within_the_kind_timeout_budget_succeeds() {
        use serde_json::json;
        use std::sync::Arc;

        use crate::packages::{KindPackages, PackageKind, PackageState};
        use crate::resolve::VendorSearch;
        use crate::sessions::tests::service_searching;

        struct TimedKinds;
        impl KindPackages for TimedKinds {
            fn kinds(&self) -> Vec<PackageKind> {
                vec![
                    PackageKind {
                        kind_id: "slow-allowed".to_owned(),
                        package_id: "ext.slow-allowed".to_owned(),
                        version: "1.0.0".to_owned(),
                        state: PackageState::Enabled,
                        description: None,
                        decl: Ok(json!({
                            "id": "slow-allowed",
                            "name": "Slow Allowed",
                            "program": ["slow-listing-cli"],
                            "resume": ["--resume", "{ref}"],
                            "model": {
                                "flag": "--model",
                                "choices": [],
                                "discover": {
                                    "args": ["models"],
                                    "format": "lines",
                                    "timeout_ms": 10000
                                }
                            }
                        })
                        .to_string()),
                    },
                    PackageKind {
                        kind_id: "tight-budget".to_owned(),
                        package_id: "ext.tight-budget".to_owned(),
                        version: "1.0.0".to_owned(),
                        state: PackageState::Enabled,
                        description: None,
                        decl: Ok(json!({
                            "id": "tight-budget",
                            "name": "Tight Budget",
                            "program": ["slow-listing-cli"],
                            "resume": ["--resume", "{ref}"],
                            "model": {
                                "flag": "--model",
                                "choices": [],
                                "discover": {
                                    "args": ["models"],
                                    "format": "lines",
                                    "timeout_ms": 400
                                }
                            }
                        })
                        .to_string()),
                    },
                ]
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let _script = write_delayed_listing_script(
            dir.path(),
            "slow-listing-cli",
            2,
            "gemini-4-neon",
            "Gemini Neon",
        );
        let (agents, _, _profile) = service_searching(
            Arc::new(TimedKinds),
            VendorSearch::fixed(test_search_env(dir.path())),
        );

        let tight = agents
            .agent_models("tight-budget", None, false)
            .expect("returns timeout status");
        assert_eq!(
            tight.error.as_ref().map(|err| err.code),
            Some(ModelListingFailure::TimedOut),
            "a kind with a 200ms budget times out on a 1s CLI"
        );
        assert!(tight.models.is_empty());

        let allowed = agents
            .agent_models("slow-allowed", None, false)
            .expect("succeeds within per-kind budget");
        assert_eq!(allowed.error, None);
        assert_eq!(
            allowed
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini-4-neon"],
            "the same 1s CLI succeeds for a kind with a 5000ms budget"
        );
    }

    #[test]
    fn one_kind_timing_out_does_not_affect_another_kind() {
        use serde_json::json;
        use std::sync::Arc;

        use crate::packages::{KindPackages, PackageKind, PackageState};
        use crate::resolve::VendorSearch;
        use crate::sessions::tests::service_searching;

        struct TwoKinds;
        impl KindPackages for TwoKinds {
            fn kinds(&self) -> Vec<PackageKind> {
                vec![
                    PackageKind {
                        kind_id: "hanging-kind".to_owned(),
                        package_id: "ext.hanging-kind".to_owned(),
                        version: "1.0.0".to_owned(),
                        state: PackageState::Enabled,
                        description: None,
                        decl: Ok(json!({
                            "id": "hanging-kind",
                            "name": "Hanging Kind",
                            "program": ["hanging-cli"],
                            "resume": ["--resume", "{ref}"],
                            "model": {
                                "flag": "--model",
                                "choices": [],
                                "discover": {
                                    "args": ["models"],
                                    "format": "lines",
                                    "timeout_ms": 3000
                                }
                            }
                        })
                        .to_string()),
                    },
                    PackageKind {
                        kind_id: "fast-kind".to_owned(),
                        package_id: "ext.fast-kind".to_owned(),
                        version: "1.0.0".to_owned(),
                        state: PackageState::Enabled,
                        description: None,
                        decl: Ok(json!({
                            "id": "fast-kind",
                            "name": "Fast Kind",
                            "program": ["fast-cli"],
                            "resume": ["--resume", "{ref}"],
                            "model": {
                                "flag": "--model",
                                "choices": [],
                                "discover": {
                                    "args": ["models"],
                                    "format": "lines",
                                    "timeout_ms": 10000
                                }
                            }
                        })
                        .to_string()),
                    },
                ]
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let _hang =
            write_delayed_listing_script(dir.path(), "hanging-cli", 15, "never-seen", "Never");
        let _fast =
            write_delayed_listing_script(dir.path(), "fast-cli", 0, "fast-model", "Fast Model");
        let (agents, _, _profile) = service_searching(
            Arc::new(TwoKinds),
            VendorSearch::fixed(test_search_env(dir.path())),
        );

        let (hang_res, (fast_res, fast_finished_before_hang)) = thread::scope(|scope| {
            let hang_done = Arc::new(AtomicBool::new(false));
            let hang_done_flag = Arc::clone(&hang_done);
            let hang_agents = agents.clone();
            let hang = scope.spawn(move || {
                let res = hang_agents.agent_models("hanging-kind", None, false);
                hang_done_flag.store(true, Ordering::SeqCst);
                res
            });
            // Give the hanging listing a head start so it is actively running while the fast kind lists.
            thread::sleep(Duration::from_millis(150));
            let fast = agents.agent_models("fast-kind", None, false);
            let before_hang = !hang_done.load(Ordering::SeqCst);
            (hang.join().expect("hang thread"), (fast, before_hang))
        });

        let fast = fast_res.expect("fast kind returns");
        assert_eq!(fast.error, None);
        assert_eq!(
            fast.models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["fast-model"]
        );
        assert!(
            fast_finished_before_hang,
            "fast kind completed while hanging kind was still waiting on its timeout"
        );

        let hang = hang_res.expect("hanging kind returns");
        assert_eq!(
            hang.error.as_ref().map(|err| err.code),
            Some(ModelListingFailure::TimedOut)
        );
        assert!(hang.models.is_empty());
    }

    fn write_toggleable_listing_script(
        dir: &Path,
        stem: &str,
        hang_flag: &Path,
        model_id: &str,
        model_label: &str,
    ) -> PathBuf {
        let flag = hang_flag.to_string_lossy();
        #[cfg(windows)]
        {
            let path = dir.join(format!("{stem}.cmd"));
            let body = format!(
                "@echo off\r\nif exist \"{flag}\" (\r\n  ping -n 20 127.0.0.1 >nul\r\n  exit /b 0\r\n)\r\necho {model_id}\t{model_label}\r\n"
            );
            std::fs::write(&path, body).expect("write toggleable listing script");
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(stem);
            let body = format!(
                "#!/bin/sh\nif [ -f \"{flag}\" ]; then\n  sleep 20\n  exit 0\nfi\nprintf '%s\\t%s\\n' '{model_id}' '{model_label}'\n"
            );
            std::fs::write(&path, body).expect("write toggleable listing script");
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
            path
        }
    }

    #[test]
    fn a_timeout_after_a_previous_success_serves_the_stale_list() {
        use serde_json::json;
        use std::sync::Arc;

        use crate::packages::{KindPackages, PackageKind, PackageState};
        use crate::resolve::VendorSearch;
        use crate::sessions::tests::service_searching;

        struct ToggleKind;
        impl KindPackages for ToggleKind {
            fn kinds(&self) -> Vec<PackageKind> {
                vec![PackageKind {
                    kind_id: "agy-like".to_owned(),
                    package_id: "ext.agy-like".to_owned(),
                    version: "1.0.0".to_owned(),
                    state: PackageState::Enabled,
                    description: None,
                    decl: Ok(json!({
                        "id": "agy-like",
                        "name": "Agy Like",
                        "program": ["toggle-listing-cli"],
                        "resume": ["--resume", "{ref}"],
                        "model": {
                            "flag": "--model",
                            "choices": [],
                            "discover": {
                                "args": ["models"],
                                "format": "lines",
                                "featured_prefix": "gemini-",
                                "timeout_ms": 2000
                            }
                        }
                    })
                    .to_string()),
                }]
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let hang_flag = dir.path().join("hang.flag");
        let _script = write_toggleable_listing_script(
            dir.path(),
            "toggle-listing-cli",
            &hang_flag,
            "gemini-4-neon",
            "Gemini Neon",
        );
        let (agents, _, profile) = service_searching(
            Arc::new(ToggleKind),
            VendorSearch::fixed(test_search_env(dir.path())),
        );

        let initial = agents
            .agent_models("agy-like", None, false)
            .expect("initial listing succeeds");
        assert_eq!(initial.error, None);
        assert!(initial.fetched_at_ms.is_some());
        assert_eq!(initial.featured, Some(1));
        assert_eq!(
            initial
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini-4-neon"]
        );

        // Next refresh times out: the last good listing stays served alongside the timeout warning.
        std::fs::write(&hang_flag, b"hang").expect("enable hang");
        let stale = agents
            .agent_models("agy-like", None, true)
            .expect("timed-out refresh keeps stale listing");
        assert_eq!(
            stale.error.as_ref().map(|err| err.code),
            Some(ModelListingFailure::TimedOut)
        );
        assert_eq!(stale.fetched_at_ms, initial.fetched_at_ms);
        assert_eq!(stale.featured, Some(1));
        assert_eq!(
            stale
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini-4-neon"],
            "a timeout after a previous success serves the stale list instead of an empty list"
        );

        // Even after a cache restart (past the freshness window), the persisted listing is kept on timeout.
        let restarted = ModelCache::in_profile(profile.path().to_path_buf());
        let k = key("agy-like", None);
        let Claim::Lead(leader) = restarted.claim(&k, u64::MAX, false) else {
            panic!("past the freshness window a restarted cache leads a fresh fetch");
        };
        let after_restart = leader.finish(Err(failure(
            ModelListingFailure::TimedOut,
            "the vendor CLI did not list its models in time",
        )));
        assert_eq!(
            after_restart.listed.as_ref().map(|fetched| fetched
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()),
            Some(vec!["gemini-4-neon"]),
            "persisted last-good listing survives a restart and a subsequent timeout"
        );
        assert_eq!(
            after_restart.failed.as_ref().map(|f| f.error.code),
            Some(ModelListingFailure::TimedOut)
        );
    }

    #[test]
    fn a_timeout_with_no_previous_list_reports_error_and_later_refresh_succeeds() {
        use serde_json::json;
        use std::sync::Arc;

        use crate::packages::{KindPackages, PackageKind, PackageState};
        use crate::resolve::VendorSearch;
        use crate::sessions::tests::service_searching;

        struct ToggleKind;
        impl KindPackages for ToggleKind {
            fn kinds(&self) -> Vec<PackageKind> {
                vec![PackageKind {
                    kind_id: "agy-cold".to_owned(),
                    package_id: "ext.agy-cold".to_owned(),
                    version: "1.0.0".to_owned(),
                    state: PackageState::Enabled,
                    description: None,
                    decl: Ok(json!({
                        "id": "agy-cold",
                        "name": "Agy Cold",
                        "program": ["cold-listing-cli"],
                        "resume": ["--resume", "{ref}"],
                        "model": {
                            "flag": "--model",
                            "choices": [],
                            "discover": {
                                "args": ["models"],
                                "format": "lines",
                                "featured_prefix": "gemini-",
                                "timeout_ms": 2000
                            }
                        }
                    })
                    .to_string()),
                }]
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let hang_flag = dir.path().join("hang.flag");
        std::fs::write(&hang_flag, b"hang").expect("start in hanging mode");
        let _script = write_toggleable_listing_script(
            dir.path(),
            "cold-listing-cli",
            &hang_flag,
            "gemini-4-neon",
            "Gemini Neon",
        );
        let (agents, _, _profile) = service_searching(
            Arc::new(ToggleKind),
            VendorSearch::fixed(test_search_env(dir.path())),
        );

        let timed_out = agents
            .agent_models("agy-cold", None, false)
            .expect("first timeout returns error view");
        assert!(timed_out.models.is_empty());
        assert_eq!(timed_out.fetched_at_ms, None);
        assert_eq!(
            timed_out.featured, None,
            "an empty listing must not report featured=Some(0)"
        );
        assert_eq!(
            timed_out.error.as_ref().map(|err| err.code),
            Some(ModelListingFailure::TimedOut)
        );

        // Once the CLI recovers, an explicit refresh bypasses the failure cache window and succeeds.
        std::fs::remove_file(&hang_flag).expect("clear hang flag");
        let refreshed = agents
            .agent_models("agy-cold", None, true)
            .expect("refresh succeeds");
        assert_eq!(refreshed.error, None);
        assert!(refreshed.fetched_at_ms.is_some());
        assert_eq!(refreshed.featured, Some(1));
        assert_eq!(
            refreshed
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini-4-neon"]
        );
    }

    #[test]
    fn persisted_listings_keep_each_account_separate_and_survive_restart() {
        let profile = tempfile::tempdir().expect("a profile");
        let alpha = key("claude", Some("alpha"));
        let beta = key("claude", Some("beta"));
        let cache = ModelCache::in_profile(profile.path().to_path_buf());
        let Claim::Lead(leader_a) = cache.claim(&alpha, 1_000, false) else {
            panic!("alpha leads");
        };
        leader_a.finish(Ok(listed("model-a")));
        let Claim::Lead(leader_b) = cache.claim(&beta, 2_000, false) else {
            panic!("beta leads");
        };
        leader_b.finish(Ok(listed("model-b")));

        cache.invalidate_account("claude", "alpha");

        let restarted = ModelCache::in_profile(profile.path().to_path_buf());
        assert!(
            matches!(restarted.claim(&alpha, 2_100, false), Claim::Lead(_)),
            "invalidated account is not read back from disk"
        );
        match restarted.claim(&beta, 2_100, false) {
            Claim::Fresh(entry) => assert_eq!(
                entry.listed.map(|f| f.models),
                Some(listed("model-b")),
                "other account's persisted listing stays intact across restart"
            ),
            other => panic!("expected fresh persisted entry for beta: {other:?}"),
        }
    }
}
