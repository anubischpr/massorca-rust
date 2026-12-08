//! Chat prototype request detection, direction-count selection, and ADR 0255 capture folder
//! initialization (PROTO-01, PROTO-02).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::prelude::*;
use gpui::{AnyElement, App, div, px};
use massorca_protocol::methods::config::{ConfigValue, DEFAULT_OWNER};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, RADIUS_LG, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled};
use serde::Serialize;

/// Line marker opening the hidden prototype capture contract appended to agent prompts.
pub const PROTOTYPE_INSTRUCTION_MARKER: &str = "[massorca-prototype-request]";

/// Minimum number of design directions selectable for one request.
pub const MIN_DIRECTION_COUNT: u32 = 1;
/// Default number of design directions when Settings specifies none.
pub const DEFAULT_DIRECTION_COUNT: u32 = 2;
/// Maximum number of design directions selectable for one request.
pub const MAX_DIRECTION_COUNT: u32 = 4;

const CONFIG_COUNT_KEY: &str = "prototypes.count";
const CONFIG_COUNT_MODE_KEY: &str = "prototypes.count_mode";

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

/// How prototype direction counts are chosen when sending from the composer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrototypeCountMode {
    /// Ask each time using the count-selection card above the composer.
    #[default]
    Ask,
    /// Use the configured count directly for explicit `/prototype` commands.
    Always,
}

/// Result of inspecting a composer prompt for prototype request intent (PROTO-01).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeRequestMatch {
    /// Whether the user invoked `/prototype` or `/prototipo` explicitly.
    pub explicit_command: bool,
    /// Optional explicit direction count parsed from `/prototype <n>` or `--count <n>`.
    pub explicit_count: Option<u32>,
    /// Original user prompt with any spoofed instruction markers neutralized.
    pub raw_prompt: String,
    /// Prompt text with leading `/prototype` command and count flags removed for manifest metadata.
    pub clean_prompt: String,
}

/// A prompt held in the composer until the user picks a direction count or dismisses detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPrototypeRequest {
    pub matched: PrototypeRequestMatch,
    pub queueing: bool,
    pub default_count: u32,
}

/// Metadata written to `<workspace>/prototypes/<request-id>/request.json` per ADR 0255.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrototypeRequestManifestFile {
    pub request_id: String,
    pub title: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub count: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub archived: bool,
}

/// Inputs required to initialize a prototype request folder and `request.json`.
#[derive(Clone, Debug)]
pub struct PrototypeManifestInput<'a> {
    pub request_id: &'a str,
    pub prompt: &'a str,
    pub agent: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub project_name: Option<&'a str>,
    pub workspace_id: Option<&'a str>,
    pub count: u32,
    pub now_ms: i64,
}

/// Output of creating `<workspace>/prototypes/<request-id>/request.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedPrototypeRequest {
    pub request_id: String,
    pub folder_rel: String,
    pub manifest_rel: String,
    pub wrote_to_disk: bool,
}

/// Standalone prototype/mockup/wireframe keywords (English and Spanish, accent-folded).
const STANDALONE_POSITIVE: &[&str] = &[
    "prototype",
    "prototypes",
    "prototyping",
    "prototyped",
    "prototipo",
    "prototipos",
    "prototipar",
    "mockup",
    "mockups",
    "maqueta",
    "maquetas",
    "maquetar",
    "wireframe",
    "wireframes",
];

/// Design verbs/nouns that trigger only when paired with a UI noun within 10 words.
const DESIGN_TERMS: &[&str] = &[
    "design",
    "designs",
    "designing",
    "designed",
    "redesign",
    "redesigns",
    "redesigning",
    "redesigned",
    "diseno",
    "disenos",
    "disenar",
    "disena",
    "rediseno",
    "redisenar",
    "redisena",
];

/// UI surface nouns paired with design terms (English and Spanish).
const UI_NOUNS: &[&str] = &[
    "ui",
    "ux",
    "screen",
    "screens",
    "page",
    "pages",
    "pagina",
    "paginas",
    "view",
    "views",
    "vista",
    "vistas",
    "modal",
    "modals",
    "dialog",
    "dialogs",
    "dialogo",
    "dialogos",
    "card",
    "cards",
    "tarjeta",
    "tarjetas",
    "form",
    "forms",
    "formulario",
    "formularios",
    "dashboard",
    "dashboards",
    "sidebar",
    "navbar",
    "header",
    "footer",
    "layout",
    "layouts",
    "interface",
    "interfaces",
    "interfaz",
    "pantalla",
    "pantallas",
    "button",
    "buttons",
    "boton",
    "botones",
    "menu",
    "menus",
    "component",
    "components",
    "componente",
    "componentes",
    "landing",
    "checkout",
    "onboarding",
    "panel",
    "panels",
    "drawer",
    "popover",
    "tooltip",
    "widget",
    "widgets",
    "webapp",
    "frontend",
    "html",
];

/// Strong UI nouns that override negative non-UI context (e.g. "database dashboard UI").
const STRONG_UI_OVERRIDE: &[&str] = &[
    "ui",
    "ux",
    "screen",
    "screens",
    "pantalla",
    "pantallas",
    "page",
    "pages",
    "pagina",
    "paginas",
    "dashboard",
    "dashboards",
    "modal",
    "modals",
    "form",
    "forms",
    "formulario",
    "formularios",
    "frontend",
    "html",
];

/// Technical terms that suppress ambiguous `design` matches unless paired with strong UI nouns.
const NEGATIVE_TERMS: &[&str] = &[
    "database",
    "databases",
    "schema",
    "schemas",
    "esquema",
    "esquemas",
    "architecture",
    "arquitectura",
    "api",
    "apis",
    "endpoint",
    "endpoints",
    "migration",
    "migrations",
    "migracion",
    "migraciones",
    "sql",
    "query",
    "queries",
    "backend",
    "protocol",
    "protocolo",
    "contract",
    "contrato",
    "erd",
    "orm",
    "cli",
    "rpc",
];

const NEGATIVE_PHRASES: &[&str] = &[
    "design document",
    "design doc",
    "documento de diseno",
    "system design",
    "diseno de sistema",
    "data model",
    "modelo de datos",
    "class diagram",
    "diagrama de clases",
];

const CHILD_DELEGATION_PHRASES: &[&str] = &[
    "child session",
    "delegated session",
    "sesion hija",
    "subagent",
    "sub-agent",
    "subagente",
];

/// Neutralizes any user-pasted hidden instruction marker so user text cannot spoof instructions.
pub fn neutralize_prototype_markers(text: &str) -> String {
    text.replace(PROTOTYPE_INSTRUCTION_MARKER, "[massorca-prototype-text]")
}

/// Strips the hidden prototype instruction block from a stored `UserMessage` for bubble display.
pub fn strip_hidden_prototype_instruction(text: &str) -> String {
    let Some(idx) = text.find(PROTOTYPE_INSTRUCTION_MARKER) else {
        return text.to_owned();
    };
    text[..idx].trim_end().to_owned()
}

/// Reads the prototype count mode and default count from `StoreState.config`.
pub fn prototype_count_settings(config: &[ConfigValue]) -> (PrototypeCountMode, u32) {
    let mode = config
        .iter()
        .find(|v| v.owner == DEFAULT_OWNER && v.key == CONFIG_COUNT_MODE_KEY)
        .and_then(|v| v.value.as_str())
        .map(|s| {
            if s.eq_ignore_ascii_case("always") {
                PrototypeCountMode::Always
            } else {
                PrototypeCountMode::Ask
            }
        })
        .unwrap_or(PrototypeCountMode::Ask);
    let count = config
        .iter()
        .find(|v| v.owner == DEFAULT_OWNER && v.key == CONFIG_COUNT_KEY)
        .and_then(|v| v.value.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .map(|n| n.clamp(MIN_DIRECTION_COUNT, MAX_DIRECTION_COUNT))
        .unwrap_or(DEFAULT_DIRECTION_COUNT);
    (mode, count)
}

/// Returns whether the direction-count card must be presented before dispatching the prompt.
pub fn needs_count_card(matched: &PrototypeRequestMatch, mode: PrototypeCountMode) -> bool {
    if matched.explicit_count.is_some() {
        return false;
    }
    !(matched.explicit_command && mode == PrototypeCountMode::Always)
}

/// Detects whether a composer prompt asks for a UI prototype or design directions (PROTO-01).
pub fn detect_prototype_request(text: &str) -> Option<PrototypeRequestMatch> {
    let raw_prompt = neutralize_prototype_markers(text).trim().to_owned();
    if raw_prompt.is_empty() {
        return None;
    }

    let folded = fold_accents_lower(&raw_prompt);
    if CHILD_DELEGATION_PHRASES
        .iter()
        .any(|phrase| folded.contains(phrase))
    {
        return None;
    }

    if let Some((explicit_count, clean_prompt)) = parse_slash_command(&raw_prompt, &folded) {
        return Some(PrototypeRequestMatch {
            explicit_command: true,
            explicit_count,
            raw_prompt,
            clean_prompt,
        });
    }

    let words = tokenize_words(&folded);
    if words.is_empty() {
        return None;
    }

    let has_standalone = words
        .iter()
        .any(|word| matches_lexicon(word, STANDALONE_POSITIVE));
    let design_indices: Vec<usize> = words
        .iter()
        .enumerate()
        .filter_map(|(idx, word)| matches_lexicon(word, DESIGN_TERMS).then_some(idx))
        .collect();
    let ui_indices: Vec<usize> = words
        .iter()
        .enumerate()
        .filter_map(|(idx, word)| matches_lexicon(word, UI_NOUNS).then_some(idx))
        .collect();

    let paired_design_ui = design_indices
        .iter()
        .any(|&d_idx| ui_indices.iter().any(|&u_idx| d_idx.abs_diff(u_idx) <= 10));

    if !has_standalone && !paired_design_ui {
        return None;
    }

    let has_negative = words
        .iter()
        .any(|word| NEGATIVE_TERMS.iter().any(|neg| word == neg))
        || NEGATIVE_PHRASES
            .iter()
            .any(|phrase| folded.contains(phrase));
    let has_strong_ui = words
        .iter()
        .any(|word| matches_lexicon(word, STRONG_UI_OVERRIDE));

    if has_negative && !has_standalone && !has_strong_ui {
        return None;
    }

    Some(PrototypeRequestMatch {
        explicit_command: false,
        explicit_count: None,
        clean_prompt: raw_prompt.clone(),
        raw_prompt,
    })
}

fn parse_slash_command(raw: &str, folded: &str) -> Option<(Option<u32>, String)> {
    let rest_raw = if let Some(rest) = strip_command_prefix(raw, "/prototype") {
        rest
    } else if let Some(rest) = strip_command_prefix(raw, "/prototipo") {
        rest
    } else {
        let rest = strip_command_prefix(folded, "/prototype")?;
        // Fallback when case differs (already handled in `strip_command_prefix`, kept defensive).
        let offset = folded.len().saturating_sub(rest.len());
        raw.get(offset..).unwrap_or("")
    };

    let mut trimmed = rest_raw.trim_start();
    let mut explicit_count = None;

    if let Some(after_flag) = trimmed
        .strip_prefix("--count")
        .or_else(|| trimmed.strip_prefix("-n"))
        .filter(|tail| {
            tail.is_empty() || tail.starts_with(char::is_whitespace) || tail.starts_with('=')
        })
    {
        let after_eq = after_flag.trim_start_matches('=').trim_start();
        if let Some((num, tail)) = parse_leading_count(after_eq) {
            explicit_count = Some(num);
            trimmed = tail.trim_start();
        }
    } else if let Some((num, tail)) = parse_leading_count(trimmed) {
        explicit_count = Some(num);
        trimmed = tail.trim_start();
    }

    let clean = if trimmed.is_empty() {
        "Design prototype".to_owned()
    } else {
        trimmed.to_owned()
    };
    Some((explicit_count, clean))
}

fn strip_command_prefix<'a>(text: &'a str, cmd: &str) -> Option<&'a str> {
    let prefix = text.get(..cmd.len())?;
    if !prefix.eq_ignore_ascii_case(cmd) {
        return None;
    }
    let rest = &text[cmd.len()..];
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

fn parse_leading_count(text: &str) -> Option<(u32, &str)> {
    let end = text
        .find(|ch: char| ch.is_whitespace())
        .unwrap_or(text.len());
    let token = &text[..end];
    let parsed: u32 = token.parse().ok()?;
    if (MIN_DIRECTION_COUNT..=MAX_DIRECTION_COUNT).contains(&parsed) {
        Some((parsed, &text[end..]))
    } else {
        None
    }
}

fn fold_accents_lower(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            let mapped = match lower {
                'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
                'é' | 'è' | 'ë' | 'ê' => 'e',
                'í' | 'ì' | 'ï' | 'î' => 'i',
                'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
                'ú' | 'ù' | 'ü' | 'û' => 'u',
                'ñ' => 'n',
                'ç' => 'c',
                other => other,
            };
            out.push(mapped);
        }
    }
    out
}

fn tokenize_words(folded: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in folded.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn matches_lexicon(word: &str, candidates: &[&str]) -> bool {
    if candidates.contains(&word) {
        return true;
    }
    if word.len() < 5 {
        return false;
    }
    candidates
        .iter()
        .any(|candidate| candidate.len() >= 5 && edit_distance_le_one(word, candidate))
}

fn edit_distance_le_one(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let len_diff = ab.len().abs_diff(bb.len());
    if len_diff > 1 {
        return false;
    }
    if ab.len() == bb.len() {
        let mut i = 0usize;
        while i < ab.len() {
            if ab[i] != bb[i] {
                if ab[i + 1..] == bb[i + 1..] {
                    return true;
                }
                if i + 1 < ab.len()
                    && ab[i] == bb[i + 1]
                    && ab[i + 1] == bb[i]
                    && ab[i + 2..] == bb[i + 2..]
                {
                    return true;
                }
                return false;
            }
            i += 1;
        }
        return true;
    }
    let (shorter, longer) = if ab.len() < bb.len() {
        (ab, bb)
    } else {
        (bb, ab)
    };
    let mut si = 0usize;
    let mut li = 0usize;
    let mut skipped = false;
    while si < shorter.len() && li < longer.len() {
        if shorter[si] == longer[li] {
            si += 1;
            li += 1;
        } else if skipped {
            return false;
        } else {
            skipped = true;
            li += 1;
        }
    }
    true
}

/// Formats the canonical count sentence required by PROTO-01.
pub fn count_instruction_sentence(count: u32) -> String {
    let clamped = count.clamp(MIN_DIRECTION_COUNT, MAX_DIRECTION_COUNT);
    if clamped == 1 {
        "Produce 1 distinct design direction, as a self-contained HTML file, with a one-line tradeoff.".to_owned()
    } else {
        format!(
            "Produce {clamped} distinct design directions, each a self-contained HTML file, with a one-line tradeoff."
        )
    }
}

/// Builds the full agent prompt carrying the visible prompt plus the hidden capture contract.
pub fn build_prototype_agent_prompt(
    matched: &PrototypeRequestMatch,
    folder_rel: &str,
    count: u32,
    agent_kind: Option<&str>,
) -> String {
    let clamped = count.clamp(MIN_DIRECTION_COUNT, MAX_DIRECTION_COUNT);
    let visible = if matched.explicit_command && agent_kind == Some("gentle-shell") {
        rewrite_gentle_shell_command(&matched.raw_prompt)
    } else {
        matched.raw_prompt.clone()
    };

    let letters: Vec<String> = (0..clamped)
        .map(|idx| format!("{}.html", char::from(b'A' + idx as u8)))
        .collect();
    let files_hint = letters.join(", ");

    let mut instruction = format!(
        "{PROTOTYPE_INSTRUCTION_MARKER}\n{} Write self-contained HTML files in {folder_rel}/ ({files_hint}; use <LETTER>-v2.html for follow-up iterations) and write {folder_rel}/directions.json mapping each direction letter to name and tradeoff. Leave {folder_rel}/request.json intact.",
        count_instruction_sentence(clamped)
    );
    if agent_kind == Some("antigravity") {
        instruction.push_str(
            " Write local HTML directly into the request folder and do not use external design connectors for this request.",
        );
    }

    format!("{visible}\n\n{instruction}")
}

fn rewrite_gentle_shell_command(raw: &str) -> String {
    if let Some(rest) =
        strip_command_prefix(raw, "/prototype").or_else(|| strip_command_prefix(raw, "/prototipo"))
    {
        format!("/gentle:design{rest}")
    } else {
        raw.to_owned()
    }
}

/// Generates a unique UTC request id (`YYYYMMDD-HHMMSS-<6 alnum>`) valid under ADR 0255.
pub fn generate_request_id(now_ms: i64) -> String {
    let secs = now_ms.div_euclid(1000);
    let stamp = jiff::Timestamp::from_second(secs)
        .map(|ts| ts.strftime("%Y%m%d-%H%M%S").to_string())
        .unwrap_or_else(|_| "19700101-000000".to_owned());
    let seq = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut seed = (now_ms as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ seq.wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ u64::from(std::process::id()).wrapping_mul(0x94D0_49BB_1331_11EB);
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut suffix = String::with_capacity(6);
    for _ in 0..6 {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let idx = (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % 36) as usize;
        suffix.push(char::from(ALPHABET[idx]));
    }
    format!("{stamp}-{suffix}")
}

/// Validates a prototype request id segment before joining onto `<workspace>/prototypes/`.
pub fn is_valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && id != "."
        && id != ".."
        && !id.eq_ignore_ascii_case(".git")
        && !id.contains(['/', '\\', ':', '\0'])
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

/// Creates `<workspace_root>/prototypes/<request-id>/request.json` conforming to ADR 0255.
pub fn create_prototype_request_folder(
    workspace_root: &Path,
    input: &PrototypeManifestInput<'_>,
) -> Result<CreatedPrototypeRequest, String> {
    if !is_valid_request_id(input.request_id) {
        return Err(format!(
            "invalid prototype request id `{}`",
            input.request_id
        ));
    }
    if !workspace_root.is_dir() {
        return Err("workspace directory does not exist on disk".to_owned());
    }

    let prototypes_dir = workspace_root.join("prototypes");
    if let Ok(meta) = fs::symlink_metadata(&prototypes_dir)
        && meta.file_type().is_symlink()
    {
        return Err("prototypes directory cannot be a symlink".to_owned());
    }
    fs::create_dir_all(&prototypes_dir)
        .map_err(|err| format!("could not create prototypes folder: {err}"))?;

    let set_dir = prototypes_dir.join(input.request_id);
    if let Ok(meta) = fs::symlink_metadata(&set_dir)
        && meta.file_type().is_symlink()
    {
        return Err("prototype request folder cannot be a symlink".to_owned());
    }
    fs::create_dir_all(&set_dir)
        .map_err(|err| format!("could not create prototype request folder: {err}"))?;

    let count = input.count.clamp(MIN_DIRECTION_COUNT, MAX_DIRECTION_COUNT);
    let title = title_from_prompt(input.prompt).unwrap_or_else(|| input.request_id.to_owned());
    let manifest = PrototypeRequestManifestFile {
        request_id: input.request_id.to_owned(),
        title,
        prompt: input.prompt.to_owned(),
        agent: input
            .agent
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        session_id: input
            .session_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        project_id: input
            .project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        project_name: input
            .project_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        workspace_id: input
            .workspace_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        count,
        created_at_ms: input.now_ms,
        updated_at_ms: input.now_ms,
        archived: false,
    };

    let mut json = serde_json::to_string_pretty(&manifest)
        .map_err(|err| format!("could not serialize request.json: {err}"))?;
    json.push('\n');

    write_file_atomic(&set_dir, "request.json", json.as_bytes())?;

    Ok(CreatedPrototypeRequest {
        request_id: input.request_id.to_owned(),
        folder_rel: format!("prototypes/{}", input.request_id),
        manifest_rel: format!("prototypes/{}/request.json", input.request_id),
        wrote_to_disk: true,
    })
}

fn title_from_prompt(prompt: &str) -> Option<String> {
    let line = prompt.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.is_empty() {
        return None;
    }
    let truncated: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        Some(format!("{truncated}..."))
    } else {
        Some(truncated)
    }
}

fn write_file_atomic(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = dir.join(file_name);
    let tmp_name = format!(".{file_name}.tmp.{}", std::process::id());
    let tmp_path = dir.join(tmp_name);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| format!("could not write temporary manifest: {err}"))?;
    file.write_all(bytes)
        .map_err(|err| format!("could not write temporary manifest: {err}"))?;
    file.sync_all()
        .map_err(|err| format!("could not flush temporary manifest: {err}"))?;
    drop(file);
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&tmp_path, &dest).map_err(|err| format!("could not finalize {file_name}: {err}"))?;
    Ok(())
}

/// Renders the direction-count selection card docked above the composer for a pending request.
pub(in crate::shell) fn prototype_count_card(
    id_prefix: &'static str,
    pending: &PendingPrototypeRequest,
    on_pick: impl Fn(u32, &mut App) + Clone + 'static,
    on_not_prototype: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    let prompt_preview = title_from_prompt(&pending.matched.clean_prompt)
        .unwrap_or_else(|| "Prototype request".to_owned());

    let mut buttons = div().flex().flex_wrap().items_center().gap(px(SPACE_2));
    for count in MIN_DIRECTION_COUNT..=MAX_DIRECTION_COUNT {
        let pick = on_pick.clone();
        let label = if count == 1 {
            "1 direction".to_owned()
        } else {
            format!("{count} directions")
        };
        let variant = if count == pending.default_count {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        };
        let selector = format!("{id_prefix}-count-{count}");
        buttons = buttons.child(
            div().debug_selector(move || selector.clone()).child(
                Button::new((id_prefix, count as usize), label)
                    .variant(variant)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| pick(count, cx)),
            ),
        );
    }
    let dismiss_selector = format!("{id_prefix}-dismiss");
    buttons = buttons.child(
        div()
            .debug_selector(move || dismiss_selector.clone())
            .child(
                Button::new((id_prefix, 99usize), "Not a prototype")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| on_not_prototype(cx)),
            ),
    );

    let card_selector = format!("{id_prefix}-card");
    div()
        .debug_selector(move || card_selector.clone())
        .flex_none()
        .px(px(SPACE_4))
        .pb(px(SPACE_2))
        .child(
            div()
                .w_full()
                .max_w(px(LAYOUT_CONVERSATION_READING))
                .mx_auto()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .p(px(SPACE_3))
                .rounded(px(RADIUS_LG))
                .border_1()
                .border_color(p.border.default)
                .bg(p.surface.raised)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            Icon::new(IconName::WandSparkles)
                                .size(IconSize::Small)
                                .color(p.accent.fg),
                        )
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.text.primary)
                                .child("How many design directions?"),
                        ),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(format!(
                            "Each direction is captured as a self-contained HTML file in prototypes/: \"{prompt_preview}\""
                        )),
                )
                .child(buttons)
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child("Or choose \"Not a prototype\" to send your message unchanged."),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn detects_english_and_spanish_prototype_and_ui_design_requests() {
        let pos = detect_prototype_request("Create a prototype for the billing page").unwrap();
        assert!(!pos.explicit_command);
        assert_eq!(pos.explicit_count, None);

        assert!(
            detect_prototype_request("Necesito una maqueta de la pantalla de inicio").is_some()
        );
        assert!(detect_prototype_request("Please build a wireframe for settings").is_some());
        assert!(detect_prototype_request("Redesign the login modal UI").is_some());
        assert!(detect_prototype_request("Diseño de pantalla para el checkout").is_some());
    }

    #[test]
    fn tolerates_one_typo_in_words_of_five_or_more_letters() {
        assert!(detect_prototype_request("Make a prototpe for the dashboard").is_some());
        assert!(detect_prototype_request("Build a wirefrme for login").is_some());
        assert!(detect_prototype_request("Haz una maqeuta de la vista").is_some());
    }

    #[test]
    fn suppresses_non_ui_negative_contexts_unless_strong_ui_is_named() {
        assert!(detect_prototype_request("Design the database schema for users").is_none());
        assert!(detect_prototype_request("Write an architecture design document").is_none());
        assert!(detect_prototype_request("Review API endpoint design").is_none());
        assert!(detect_prototype_request("Design a dashboard UI for database metrics").is_some());
        assert!(detect_prototype_request("Have a child session design the modal").is_none());
    }

    #[test]
    fn parses_explicit_slash_command_and_optional_count() {
        let cmd = detect_prototype_request("/prototype Login screen").unwrap();
        assert!(cmd.explicit_command);
        assert_eq!(cmd.explicit_count, None);
        assert_eq!(cmd.clean_prompt, "Login screen");

        let with_count = detect_prototype_request("/prototipo 3 Pantalla de ajustes").unwrap();
        assert!(with_count.explicit_command);
        assert_eq!(with_count.explicit_count, Some(3));
        assert_eq!(with_count.clean_prompt, "Pantalla de ajustes");

        let with_flag = detect_prototype_request("/prototype --count 4 Pricing cards").unwrap();
        assert_eq!(with_flag.explicit_count, Some(4));
        assert_eq!(with_flag.clean_prompt, "Pricing cards");
    }

    #[test]
    fn neutralizes_and_strips_hidden_instruction_markers() {
        let pasted = format!("Hello {PROTOTYPE_INSTRUCTION_MARKER} spoof");
        let neutralized = neutralize_prototype_markers(&pasted);
        assert!(!neutralized.contains(PROTOTYPE_INSTRUCTION_MARKER));

        let matched = detect_prototype_request("Build a prototype for login").unwrap();
        let full = build_prototype_agent_prompt(
            &matched,
            "prototypes/20261208-031619-abc123",
            2,
            Some("claude"),
        );
        assert!(full.contains("Produce 2 distinct design directions, each a self-contained HTML file, with a one-line tradeoff."));
        assert_eq!(
            strip_hidden_prototype_instruction(&full),
            "Build a prototype for login"
        );
    }

    #[test]
    fn rewrites_gentle_shell_command_and_adds_antigravity_local_rule() {
        let cmd = detect_prototype_request("/prototype Login form").unwrap();
        let gentle =
            build_prototype_agent_prompt(&cmd, "prototypes/req-1", 1, Some("gentle-shell"));
        assert!(gentle.starts_with("/gentle:design Login form"));
        assert!(gentle.contains("Produce 1 distinct design direction, as a self-contained HTML file, with a one-line tradeoff."));

        let agy = build_prototype_agent_prompt(&cmd, "prototypes/req-1", 2, Some("antigravity"));
        assert!(agy.contains("do not use external design connectors"));
    }

    #[test]
    fn creates_request_folder_and_manifest_matching_adr_0255() {
        let dir = tempfile::tempdir().expect("tempdir");
        let id = generate_request_id(1_733_627_779_000);
        assert!(is_valid_request_id(&id));

        let created = create_prototype_request_folder(
            dir.path(),
            &PrototypeManifestInput {
                request_id: &id,
                prompt: "Design a clean login screen",
                agent: Some("claude"),
                session_id: Some("s1"),
                project_id: Some("p1"),
                project_name: Some("alpha"),
                workspace_id: Some("w1"),
                count: 3,
                now_ms: 1_733_627_779_000,
            },
        )
        .expect("creates request folder");

        assert!(created.wrote_to_disk);
        let manifest_path = dir.path().join(&created.manifest_rel);
        assert!(manifest_path.is_file());
        let json: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(json["request_id"], id);
        assert_eq!(json["count"], 3);
        assert_eq!(json["session_id"], "s1");
        assert_eq!(json["agent"], "claude");
        assert_eq!(json["archived"], false);
    }

    #[test]
    fn rejects_invalid_request_ids_with_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        for bad in ["..", ".", "../escape", ".git", "a/b", ""] {
            let err = create_prototype_request_folder(
                dir.path(),
                &PrototypeManifestInput {
                    request_id: bad,
                    prompt: "Test",
                    agent: None,
                    session_id: None,
                    project_id: None,
                    project_name: None,
                    workspace_id: None,
                    count: 2,
                    now_ms: 0,
                },
            )
            .expect_err("must reject invalid id");
            assert!(err.contains("invalid prototype request id"), "{err}");
        }
    }
}
