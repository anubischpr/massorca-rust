//! A kind's standing launch settings (decision 0174): a program that replaces the declared ones, arguments added after
//! the kind's own and before a start's, and variables set in every run, below a start's own. They apply to every
//! terminal and chat run of the kind, resumes included, and to the kind's sign-in, account and one-shot runs, which use
//! the same program.
//!
//! The settings are kept sealed in the profile's vault, one row per kind, because an environment value may be a secret.
//! No value is ever logged, printed by `Debug`, or returned over the wire: a reader gets the variable names only.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use massorca_core_vault::{EnvClass, env_name_class};
use massorca_protocol::methods::agents::{KindSettings, KindSettingsSetParams};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::kind::{KindDecl, PLANNER_FIELD, valid_option_value};
use crate::model_catalog::Listed;
use crate::provided_env::{ProviderError, SecretGrant, has_reserved_prefix, same_name};

/// Most standing arguments of a kind.
pub const MAX_ARGS: usize = 256;
/// Most standing variables of a kind.
pub const MAX_ENV: usize = 256;
/// Longest program, argument, name or value, in bytes.
pub const MAX_TEXT_BYTES: usize = 8 * 1024;

/// The stored settings of one kind. `Debug` lists variable names, never values; values are zeroed on drop.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The launch options set, by field id, each a model id (decision 0211). Not secrets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}

impl Drop for StandingSettings {
    fn drop(&mut self) {
        for value in self.env.values_mut() {
            value.zeroize();
        }
    }
}

impl fmt::Debug for StandingSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StandingSettings")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("options", &self.options)
            .finish()
    }
}

/// The variables a run gets ([`StandingSettings::env_for`]). `Debug` lists names, never values.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RunEnv {
    /// The caller's variables with the standing ones under them.
    pub env: BTreeMap<String, String>,
    /// The names in `env` whose value is a standing one: the caller set no variable of that name.
    pub standing: BTreeSet<String>,
    /// The run got at least one standing variable, so it holds secrets.
    pub holds_secrets: bool,
}

impl fmt::Debug for RunEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunEnv")
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("standing", &self.standing)
            .field("holds_secrets", &self.holds_secrets)
            .finish()
    }
}

/// Why a change to a kind's settings was refused. Messages name fields and variable names, never a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error(
        "the program must be an absolute path or a bare program name, without control characters, at most 8 KiB"
    )]
    InvalidProgram,
    #[error("the arguments must be at most {MAX_ARGS}, each at most 8 KiB and without NUL")]
    InvalidArgs,
    #[error(
        "invalid variable name {0}; use a non-empty name of at most 8 KiB without `=` or control characters"
    )]
    InvalidName(String),
    #[error("{0} is set by MassOrca for every run; use another name")]
    ReservedName(String),
    #[error(
        "{0} can load code, redirect lookups or change what is trusted, so a run holding secrets may not receive it; use another name"
    )]
    DangerousName(String),
    #[error("the value of {0} must be at most 8 KiB and without NUL")]
    InvalidValue(String),
    #[error("a kind takes at most {MAX_ENV} variables")]
    TooManyVariables,
    #[error("{0} is not a launch option the kind declares")]
    UnknownOption(String),
    #[error("the value of {0} must be a model id of letters, digits, - _ . : or /")]
    InvalidOption(String),
}

/// The model ids a launch option may take: the kind's declared choices, and what its last listing gives, as a start names
/// them: a row's id, a variant's id, and a grouped row's id with each level (decision 0211).
pub(crate) fn listed_option_ids(decl: &KindDecl, rows: &[Listed]) -> Vec<String> {
    let mut ids: Vec<String> = decl.model.as_ref().map_or_else(Vec::new, |model| {
        model
            .choices
            .iter()
            .map(|choice| choice.id.clone())
            .collect()
    });
    for row in rows {
        ids.push(row.id.clone());
        ids.extend(row.variants.iter().map(|variant| variant.id.clone()));
        ids.extend(
            row.efforts
                .iter()
                .flatten()
                .map(|level| format!("{}-{level}", row.id)),
        );
    }
    ids
}

impl KindDecl {
    /// The launch option arguments a start passes (decision 0211): `<flag>` and one JSON object,
    /// `{"<json_path>":{"<field>":"<model id>"}}` with the fields the settings set, when the start's model takes the
    /// declared prefix. A planner variant's `effort` is its planner level, sent as `<planner>-<effort>` over the stored
    /// planner. Nothing when no field is set or the model does not take the settings.
    #[must_use]
    pub(crate) fn launch_settings_args(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
        standing: &StandingSettings,
    ) -> Vec<String> {
        let Some(launch) = self
            .launch_settings
            .as_ref()
            .filter(|launch| launch.applies_to(model))
        else {
            return Vec::new();
        };
        let mut options = standing.options.clone();
        if let (Some(planner), Some(level)) = (self.planner_of(model), effort) {
            options.insert(PLANNER_FIELD.to_owned(), format!("{planner}-{level}"));
        }
        let fields: serde_json::Map<String, serde_json::Value> = launch
            .fields
            .iter()
            .filter_map(|field| {
                options
                    .get(&field.id)
                    .map(|value| (field.id.clone(), serde_json::Value::String(value.clone())))
            })
            .collect();
        if fields.is_empty() {
            return Vec::new();
        }
        let mut root = serde_json::Map::new();
        root.insert(launch.json_path.clone(), serde_json::Value::Object(fields));
        vec![
            launch.flag.clone(),
            serde_json::Value::Object(root).to_string(),
        ]
    }
}

impl StandingSettings {
    /// Whether nothing is set: such settings are removed instead of stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.program.is_none()
            && self.args.is_empty()
            && self.env.is_empty()
            && self.options.is_empty()
    }

    /// The standing arguments, then the caller's: an option given at the start comes later, so it wins.
    #[must_use]
    pub fn args_with(&self, caller: &[String]) -> Vec<String> {
        self.args.iter().chain(caller).cloned().collect()
    }

    /// The standing variables with the caller's on top: a name the caller sets (compared without case on Windows)
    /// replaces the standing one.
    #[must_use]
    pub fn env_with(&self, caller: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = self
            .env
            .iter()
            .filter(|(name, _)| !caller.keys().any(|set| same_name(set, name)))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        env.extend(
            caller
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        env
    }

    /// The variables a run gets, which of them are standing ones, and whether it holds secrets because of them (decision
    /// 0174, amendment A1): the standing variables under the caller's, only for a caller the vault provides secrets to
    /// (host-admin scope, decision 0071). A standing value may be a secret, so a run that gets one holds secrets; any
    /// other caller's run gets its own variables only.
    #[must_use]
    pub fn env_for(&self, grant: SecretGrant, caller: &BTreeMap<String, String>) -> RunEnv {
        match grant {
            SecretGrant::Provide => {
                let standing = self
                    .env
                    .keys()
                    .filter(|name| !caller.keys().any(|set| same_name(set, name)))
                    .cloned()
                    .collect();
                RunEnv {
                    env: self.env_with(caller),
                    standing,
                    holds_secrets: !self.env.is_empty(),
                }
            }
            SecretGrant::Withhold(_) => RunEnv {
                env: caller.clone(),
                standing: BTreeSet::new(),
                holds_secrets: false,
            },
        }
    }

    /// Applies `change` to these settings, checking every value it sets against `decl`.
    ///
    /// # Errors
    /// The first value refused; the settings are then unchanged.
    pub fn apply(
        &mut self,
        change: &KindSettingsSetParams,
        decl: &KindDecl,
    ) -> Result<(), SettingsError> {
        let mut next = self.clone();
        if let Some(program) = &change.program {
            next.program = if program.is_empty() {
                None
            } else {
                check_program(program)?;
                Some(program.clone())
            };
        }
        if let Some(args) = &change.args {
            if args.len() > MAX_ARGS
                || args
                    .iter()
                    .any(|arg| arg.len() > MAX_TEXT_BYTES || arg.contains('\0'))
            {
                return Err(SettingsError::InvalidArgs);
            }
            next.args.clone_from(args);
        }
        for name in &change.remove_env {
            next.env.retain(|stored, _| !same_name(stored, name));
        }
        for (name, value) in &change.env {
            check_name(name, decl)?;
            if value.len() > MAX_TEXT_BYTES || value.contains('\0') {
                return Err(SettingsError::InvalidValue(name.clone()));
            }
            next.env.retain(|stored, _| !same_name(stored, name));
            next.env.insert(name.clone(), value.clone());
        }
        if next.env.len() > MAX_ENV {
            return Err(SettingsError::TooManyVariables);
        }
        for name in &change.remove_options {
            next.options.remove(name);
        }
        for (field, value) in &change.options {
            if decl
                .launch_settings
                .as_ref()
                .and_then(|launch| launch.field(field))
                .is_none()
            {
                return Err(SettingsError::UnknownOption(field.clone()));
            }
            if !valid_option_value(value) {
                return Err(SettingsError::InvalidOption(field.clone()));
            }
            next.options.insert(field.clone(), value.clone());
        }
        *self = next;
        Ok(())
    }

    /// What a reader sees: the program, the arguments and the variable names.
    #[must_use]
    pub fn view(&self, kind: &str) -> KindSettings {
        KindSettings {
            kind: kind.to_owned(),
            program: self.program.clone(),
            args: self.args.clone(),
            env_names: self.env.keys().cloned().collect(),
            endpoint_overrides: self
                .env
                .keys()
                .filter(|name| env_name_class(name) == EnvClass::Endpoint)
                .cloned()
                .collect(),
            launch_fields: Vec::new(),
            options: self.options.clone(),
        }
    }

    /// The stored text. It holds the values, so it is zeroed on drop.
    pub(crate) fn to_text(&self) -> Zeroizing<String> {
        Zeroizing::new(serde_json::to_string(self).unwrap_or_default())
    }

    /// Settings from their stored text; `None` when the text is not settings.
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// An absolute path or a bare name, as the program search resolves them; no control character.
fn check_program(program: &str) -> Result<(), SettingsError> {
    let path = std::path::Path::new(program);
    let bare = !program.contains(['/', '\\']);
    if program.len() > MAX_TEXT_BYTES
        || program.chars().any(char::is_control)
        || !(bare || path.is_absolute())
    {
        return Err(SettingsError::InvalidProgram);
    }
    Ok(())
}

/// A name a process can take, that no launch sets for itself (not `MASSORCA_*` and not the kind's credential home), and
/// that is not of the injection class ([`env_name_class`], the vault's own classes). The endpoint class, a base URL or
/// a proxy, is accepted (decision 0174, amendment A5): a secret still may not take such a name.
fn check_name(name: &str, decl: &KindDecl) -> Result<(), SettingsError> {
    if name.is_empty()
        || name.len() > MAX_TEXT_BYTES
        || name.contains('=')
        || name.chars().any(char::is_control)
    {
        return Err(SettingsError::InvalidName(name.to_owned()));
    }
    let credential_home = decl
        .credentials
        .as_ref()
        .is_some_and(|credentials| same_name(name, &credentials.home_env));
    if has_reserved_prefix(name) || credential_home {
        return Err(SettingsError::ReservedName(name.to_owned()));
    }
    if env_name_class(name) == EnvClass::Injection {
        return Err(SettingsError::DangerousName(name.to_owned()));
    }
    Ok(())
}

/// Where the settings are kept: the profile's vault in the service.
pub trait SettingsVault: Send + Sync {
    /// The stored text of `kind`'s settings, or `None` when it has none.
    ///
    /// # Errors
    /// Why the vault could not read it; the message names no value.
    fn load(&self, kind: &str) -> Result<Option<Zeroizing<String>>, ProviderError>;

    /// Stores `text` as `kind`'s settings, replacing any stored before.
    ///
    /// # Errors
    /// Why the vault could not store it; the message names no value.
    fn save(&self, kind: &str, text: &str) -> Result<(), ProviderError>;

    /// Removes `kind`'s settings; whether any were stored.
    ///
    /// # Errors
    /// Why the vault could not remove them.
    fn remove(&self, kind: &str) -> Result<bool, ProviderError>;
}

/// The settings store the agents service uses. Cheap to clone; changes are serialised, so two changes of one kind never
/// lose each other's part.
#[derive(Clone)]
pub struct KindSettingsStore {
    vault: Arc<dyn SettingsVault>,
    changes: Arc<Mutex<()>>,
}

impl fmt::Debug for KindSettingsStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KindSettingsStore")
    }
}

impl KindSettingsStore {
    pub fn new(vault: impl SettingsVault + 'static) -> Self {
        Self {
            vault: Arc::new(vault),
            changes: Arc::new(Mutex::new(())),
        }
    }

    /// A store held in memory, for tests and for a service without a vault.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::new(MemoryVault::default())
    }

    /// `kind`'s settings, waiting at most `timeout` for the vault; empty when it has none.
    ///
    /// # Errors
    /// The vault's refusal, a slow vault, or stored text that is not settings.
    pub fn load_bounded(
        &self,
        kind: &str,
        timeout: Duration,
    ) -> Result<StandingSettings, ProviderError> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let (vault, kind) = (Arc::clone(&self.vault), kind.to_owned());
        std::thread::Builder::new()
            .name("kind-settings".to_owned())
            .spawn(move || {
                let _ = sender.send(vault.load(&kind));
            })
            .map_err(|_| ProviderError("the vault reader could not start".to_owned()))?;
        let text = receiver.recv_timeout(timeout).map_err(|_| {
            ProviderError(format!(
                "the vault did not answer within {} seconds",
                timeout.as_secs()
            ))
        })??;
        parse(text.as_ref().map(|text| text.as_str()))
    }

    /// Reads `kind`'s settings, lets `change` edit them, and stores the result, all under the change lock. Empty settings
    /// are removed instead of stored.
    ///
    /// # Errors
    /// The vault's refusal, or `change`'s.
    pub fn update<E: From<ProviderError>>(
        &self,
        kind: &str,
        change: impl FnOnce(&mut StandingSettings) -> Result<(), E>,
    ) -> Result<StandingSettings, E> {
        let _changing = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = self.vault.load(kind)?;
        let mut settings = parse(stored.as_ref().map(|text| text.as_str()))?;
        change(&mut settings)?;
        if settings.is_empty() {
            self.vault.remove(kind)?;
        } else {
            self.vault.save(kind, &settings.to_text())?;
        }
        Ok(settings)
    }

    /// Removes `kind`'s settings; whether any were stored.
    ///
    /// # Errors
    /// The vault's refusal.
    pub fn remove(&self, kind: &str) -> Result<bool, ProviderError> {
        let _changing = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        self.vault.remove(kind)
    }

    /// `kind`'s settings, read without a time limit; empty when it has none.
    ///
    /// # Errors
    /// The vault's refusal, or stored text that is not settings.
    pub fn load(&self, kind: &str) -> Result<StandingSettings, ProviderError> {
        parse(self.vault.load(kind)?.as_ref().map(|text| text.as_str()))
    }
}

fn parse(text: Option<&str>) -> Result<StandingSettings, ProviderError> {
    match text {
        None => Ok(StandingSettings::default()),
        Some(text) => StandingSettings::from_text(text)
            .ok_or_else(|| ProviderError("the stored settings could not be read".to_owned())),
    }
}

/// Settings kept in memory, by kind.
#[derive(Default)]
struct MemoryVault(Mutex<HashMap<String, Zeroizing<String>>>);

impl SettingsVault for MemoryVault {
    fn load(&self, kind: &str) -> Result<Option<Zeroizing<String>>, ProviderError> {
        let stored = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(stored.get(kind).cloned())
    }

    fn save(&self, kind: &str, text: &str) -> Result<(), ProviderError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind.to_owned(), Zeroizing::new(text.to_owned()));
        Ok(())
    }

    fn remove(&self, kind: &str) -> Result<bool, ProviderError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(kind)
            .is_some())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use massorca_protocol::methods::agents::KindSettingsSetParams;
    use serde_json::json;

    use super::{KindSettingsStore, SettingsError, StandingSettings};
    use crate::kind::KindDecl;
    use crate::provided_env::SecretGrant;

    const SECRET: &str = "placeholder-standing-8b2d";

    fn decl() -> KindDecl {
        KindDecl::from_json(
            &json!({
                "id": "fake",
                "name": "Fake",
                "program": ["fake"],
                "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] }
            })
            .to_string(),
        )
        .expect("parses")
    }

    fn change() -> KindSettingsSetParams {
        KindSettingsSetParams {
            kind: "fake".to_owned(),
            ..Default::default()
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_change_sets_replaces_and_removes_only_what_it_names() {
        let mut settings = StandingSettings::default();
        settings
            .apply(
                &KindSettingsSetParams {
                    program: Some("fake-wrapper".to_owned()),
                    args: Some(vec!["--model".to_owned(), "standing".to_owned()]),
                    env: env(&[("A", "1"), ("B", "2")]),
                    ..change()
                },
                &decl(),
            )
            .unwrap();
        settings
            .apply(
                &KindSettingsSetParams {
                    env: env(&[("B", "3")]),
                    remove_env: vec!["A".to_owned()],
                    ..change()
                },
                &decl(),
            )
            .unwrap();
        assert_eq!(settings.program.as_deref(), Some("fake-wrapper"));
        assert_eq!(settings.args, ["--model", "standing"]);
        assert_eq!(settings.env, env(&[("B", "3")]));

        settings
            .apply(
                &KindSettingsSetParams {
                    program: Some(String::new()),
                    args: Some(Vec::new()),
                    remove_env: vec!["B".to_owned()],
                    ..change()
                },
                &decl(),
            )
            .unwrap();
        assert!(settings.is_empty(), "{settings:?}");
    }

    #[test]
    fn a_refused_change_leaves_the_settings_as_they_were_and_names_no_value() {
        let mut settings = StandingSettings::default();
        settings
            .apply(
                &KindSettingsSetParams {
                    args: Some(vec!["--kept".to_owned()]),
                    ..change()
                },
                &decl(),
            )
            .unwrap();
        let before = settings.clone();
        for (refused, expected) in [
            (
                KindSettingsSetParams {
                    program: Some("relative/agent".to_owned()),
                    ..change()
                },
                SettingsError::InvalidProgram,
            ),
            (
                KindSettingsSetParams {
                    args: Some(vec!["a\0b".to_owned()]),
                    ..change()
                },
                SettingsError::InvalidArgs,
            ),
            (
                KindSettingsSetParams {
                    env: env(&[("MASSORCA_SESSION_ID", SECRET)]),
                    ..change()
                },
                SettingsError::ReservedName("MASSORCA_SESSION_ID".to_owned()),
            ),
            (
                KindSettingsSetParams {
                    env: env(&[("FAKE_AGENT_HOME", SECRET)]),
                    ..change()
                },
                SettingsError::ReservedName("FAKE_AGENT_HOME".to_owned()),
            ),
            (
                KindSettingsSetParams {
                    env: env(&[("A=B", SECRET)]),
                    ..change()
                },
                SettingsError::InvalidName("A=B".to_owned()),
            ),
            (
                KindSettingsSetParams {
                    args: Some(vec!["--changed".to_owned()]),
                    env: env(&[("TOKEN", "with\0nul")]),
                    ..change()
                },
                SettingsError::InvalidValue("TOKEN".to_owned()),
            ),
        ] {
            let error = settings.apply(&refused, &decl()).unwrap_err();
            assert_eq!(error, expected);
            assert!(!error.to_string().contains(SECRET), "{error}");
            assert_eq!(settings, before, "a refused change changes nothing");
        }
    }

    fn orchestrator() -> KindDecl {
        KindDecl::from_json(
            &json!({
                "id": "antigravity",
                "name": "Antigravity",
                "program": ["agy"],
                "launch_settings": {
                    "flag": "--settings",
                    "json_path": "orchestrator",
                    "when_model_prefix": "gemini-pro-orchestrator",
                    "fields": [
                        { "id": "planner", "label": "Orchestrator model", "help": "Plans the work." },
                        { "id": "executor", "label": "Executor model", "help": "Carries out the plan." }
                    ]
                }
            })
            .to_string(),
        )
        .expect("the kind parses")
    }

    fn options(pairs: &[(&str, &str)]) -> StandingSettings {
        let mut settings = StandingSettings::default();
        settings.options = pairs
            .iter()
            .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
            .collect();
        settings
    }

    #[test]
    fn an_orchestrator_start_passes_the_set_fields_as_one_settings_argument() {
        let both = options(&[
            ("planner", "gemini-4-neon-high"),
            ("executor", "gemini-4-hydrogen-high"),
        ]);
        let args =
            orchestrator().launch_settings_args(Some("gemini-pro-orchestrator-argon"), None, &both);
        assert_eq!(args.len(), 2, "{args:?}");
        assert_eq!(args[0], "--settings");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&args[1]).expect("json"),
            json!({ "orchestrator": {
                "planner": "gemini-4-neon-high",
                "executor": "gemini-4-hydrogen-high"
            } })
        );

        let planner = options(&[("planner", "gemini-4-neon-high")]);
        assert_eq!(
            orchestrator().launch_settings_args(Some("gemini-pro-orchestrator"), None, &planner),
            [
                "--settings",
                r#"{"orchestrator":{"planner":"gemini-4-neon-high"}}"#
            ]
        );
    }

    #[test]
    fn no_settings_argument_without_a_set_field_or_an_orchestrator_model() {
        let set = options(&[("planner", "gemini-4-neon-high")]);
        let decl = orchestrator();
        assert!(decl.launch_settings_args(None, None, &set).is_empty());
        assert!(
            decl.launch_settings_args(Some("gemini-4-neon-high"), None, &set)
                .is_empty()
        );
        assert!(
            decl.launch_settings_args(
                Some("gemini-pro-orchestrator"),
                None,
                &StandingSettings::default()
            )
            .is_empty()
        );
    }

    /// Antigravity's shape: the Orchestrator's variants take their planner's levels.
    fn planned_json() -> serde_json::Value {
        json!({
                "id": "antigravity",
                "name": "Antigravity",
                "program": ["agy"],
                "model": {
                    "flag": "--model",
                    "choices": [],
                    "discover": {
                        "args": ["models"],
                        "format": "lines",
                        "group_variants": true,
                        "variant_planners": [
                            { "variant": "gemini-pro-orchestrator-carbon", "planner": "gemini-4-carbon" },
                            { "variant": "gemini-pro-orchestrator-argon", "planner": "claude-opus-5-5", "note": "Confirmed by the owner on 2026-12-01." }
                        ]
                    }
                },
                "effort": {
                    "flag": "--effort",
                    "levels": [
                        { "id": "low", "label": "Low" },
                        { "id": "medium", "label": "Medium" },
                        { "id": "high", "label": "High" }
                    ]
                },
                "launch_settings": {
                    "flag": "--settings",
                    "json_path": "orchestrator",
                    "when_model_prefix": "gemini-pro-orchestrator",
                    "fields": [
                        { "id": "planner", "label": "Orchestrator model", "help": "Plans the work." },
                        { "id": "executor", "label": "Executor model", "help": "Carries out the plan." }
                    ]
                }
        })
    }

    fn planned_orchestrator() -> KindDecl {
        KindDecl::from_json(&planned_json().to_string()).expect("the kind parses")
    }

    #[test]
    fn a_planner_variant_sends_its_level_as_the_planner_and_no_effort_flag() {
        let decl = planned_orchestrator();
        assert!(decl.problems().is_empty(), "{:?}", decl.problems());
        let stored = options(&[
            ("planner", "gemini-4-neon-high"),
            ("executor", "gemini-4-hydrogen-high"),
        ]);
        let args = decl.launch_settings_args(
            Some("gemini-pro-orchestrator-carbon"),
            Some("medium"),
            &stored,
        );
        assert_eq!(
            args,
            [
                "--settings",
                r#"{"orchestrator":{"executor":"gemini-4-hydrogen-high","planner":"gemini-4-carbon-medium"}}"#
            ]
        );
        assert_eq!(
            decl.option_args(Some("gemini-pro-orchestrator-carbon"), Some("medium"))
                .expect("valid"),
            ["--model", "gemini-pro-orchestrator-carbon"],
            "a planner variant sends its model and no --effort flag"
        );
    }

    #[test]
    fn a_planner_variant_without_a_saved_or_picked_level_keeps_the_saved_planner() {
        let decl = planned_orchestrator();
        let stored = options(&[("planner", "gemini-4-neon-high")]);
        assert_eq!(
            decl.launch_settings_args(Some("gemini-pro-orchestrator-argon"), None, &stored),
            [
                "--settings",
                r#"{"orchestrator":{"planner":"gemini-4-neon-high"}}"#
            ]
        );
    }

    #[test]
    fn a_planner_field_is_required_and_planners_need_grouped_variants() {
        let mut value = planned_json();
        value["launch_settings"]["fields"] =
            json!([{ "id": "executor", "label": "E", "help": "h" }]);
        let decl = KindDecl::from_json(&value.to_string()).expect("parses");
        assert!(
            decl.problems()
                .iter()
                .any(|problem| problem.contains("variant_planners"))
        );
    }

    #[test]
    fn a_change_names_only_a_declared_field_and_a_model_id_value() {
        let decl = orchestrator();
        let mut settings = StandingSettings::default();
        let unknown = KindSettingsSetParams {
            kind: "antigravity".into(),
            options: BTreeMap::from([("bogus".to_owned(), "gemini-4-neon-high".to_owned())]),
            ..KindSettingsSetParams::default()
        };
        assert_eq!(
            settings.apply(&unknown, &decl),
            Err(SettingsError::UnknownOption("bogus".into()))
        );
        let spaced = KindSettingsSetParams {
            kind: "antigravity".into(),
            options: BTreeMap::from([("planner".to_owned(), "has space".to_owned())]),
            ..KindSettingsSetParams::default()
        };
        assert_eq!(
            settings.apply(&spaced, &decl),
            Err(SettingsError::InvalidOption("planner".into()))
        );
        assert!(
            settings.options.is_empty(),
            "a refused change stores nothing"
        );
    }

    #[test]
    fn the_listed_ids_are_a_row_its_variants_and_each_level_of_a_grouped_row() {
        use crate::kind::ListingFormat;
        let mut grouped = crate::model_catalog::parse_listing(
            ListingFormat::Lines,
            "gemini-4-neon\tGemini 4 Neon\n",
        )
        .remove(0);
        grouped.efforts = Some(vec!["high".to_owned(), "xhigh".to_owned()]);
        let ids = super::listed_option_ids(&orchestrator(), &[grouped]);
        assert!(ids.contains(&"gemini-4-neon".to_owned()));
        assert!(ids.contains(&"gemini-4-neon-high".to_owned()));
        assert!(ids.contains(&"gemini-4-neon-xhigh".to_owned()));
        assert!(!ids.contains(&"gemini-4-neon-low".to_owned()));
    }

    #[test]
    fn the_view_shows_the_set_options_and_their_values() {
        let view = options(&[("planner", "gemini-4-neon-high")]).view("antigravity");
        assert_eq!(
            view.options.get("planner").map(String::as_str),
            Some("gemini-4-neon-high")
        );
        assert!(
            view.launch_fields.is_empty(),
            "the service fills the declared fields"
        );
    }

    #[test]
    fn the_caller_comes_after_the_standing_arguments_and_wins_each_variable() {
        let settings = StandingSettings {
            program: None,
            args: vec!["--model".to_owned(), "standing".to_owned()],
            env: env(&[("SHARED", "standing"), ("ONLY_STANDING", "s")]),
            options: BTreeMap::new(),
        };
        assert_eq!(
            settings.args_with(&["--model".to_owned(), "caller".to_owned()]),
            ["--model", "standing", "--model", "caller"]
        );
        let merged = settings.env_with(&env(&[("SHARED", "caller")]));
        assert_eq!(merged, env(&[("SHARED", "caller"), ("ONLY_STANDING", "s")]));
    }

    #[test]
    fn standing_variables_reach_only_a_host_admin_run_and_mark_it_as_holding_secrets() {
        let settings = StandingSettings {
            program: None,
            args: Vec::new(),
            env: env(&[("SHARED", "standing"), ("API_TOKEN", SECRET)]),
            options: BTreeMap::new(),
        };
        let caller = env(&[("SHARED", "caller")]);

        let granted = settings.env_for(SecretGrant::Provide, &caller);
        assert_eq!(
            granted.env,
            env(&[("SHARED", "caller"), ("API_TOKEN", SECRET)])
        );
        assert!(
            granted.holds_secrets,
            "a run that gets standing variables holds secrets"
        );

        let withheld = settings.env_for(SecretGrant::Withhold("not admin"), &caller);
        assert_eq!(
            withheld.env, caller,
            "a non-admin run gets its own variables only"
        );
        assert!(!withheld.holds_secrets);

        let plain = StandingSettings::default().env_for(SecretGrant::Provide, &caller);
        assert_eq!(plain.env, caller);
        assert!(
            !plain.holds_secrets,
            "no standing variable, nothing to hold"
        );
    }

    #[test]
    fn an_endpoint_name_is_accepted_and_the_view_marks_it_by_name() {
        let mut settings = StandingSettings::default();
        settings
            .apply(
                &KindSettingsSetParams {
                    env: env(&[
                        ("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/"),
                        ("https_proxy", "http://proxy.example.invalid:8080"),
                        ("API_TOKEN", SECRET),
                    ]),
                    ..change()
                },
                &decl(),
            )
            .expect("an endpoint name is a standing setting");
        let view = settings.view("fake");
        assert_eq!(
            view.env_names,
            ["ANTHROPIC_BASE_URL", "API_TOKEN", "https_proxy"]
        );
        assert_eq!(
            view.endpoint_overrides,
            ["ANTHROPIC_BASE_URL", "https_proxy"]
        );
        let wire = serde_json::to_string(&view).unwrap();
        assert!(
            !wire.contains("127.0.0.1")
                && !wire.contains("example.invalid")
                && !wire.contains(SECRET),
            "{wire}"
        );
    }

    #[test]
    fn the_standing_names_a_run_gets_exclude_those_the_caller_replaces() {
        let settings = StandingSettings {
            program: None,
            args: Vec::new(),
            env: env(&[("FAKE_BASE_URL", "http://127.0.0.1:9/"), ("SHARED", "s")]),
            options: BTreeMap::new(),
        };
        let run = settings.env_for(SecretGrant::Provide, &env(&[("SHARED", "caller")]));
        assert_eq!(
            run.standing.iter().map(String::as_str).collect::<Vec<_>>(),
            ["FAKE_BASE_URL"]
        );
        let shown = format!("{run:?}");
        assert!(
            !shown.contains("127.0.0.1") && !shown.contains("caller"),
            "{shown}"
        );
        let withheld = settings.env_for(SecretGrant::Withhold("not admin"), &BTreeMap::new());
        assert!(withheld.env.is_empty() && withheld.standing.is_empty());
    }

    #[test]
    fn an_injection_name_is_refused_when_it_is_set() {
        let mut settings = StandingSettings::default();
        for name in [
            "LD_PRELOAD",
            "NODE_OPTIONS",
            "DYLD_INSERT_LIBRARIES",
            "NODE_EXTRA_CA_CERTS",
            // A download mirror: the tool fetches a binary from it and runs it, so it is not a traffic route.
            "PUPPETEER_DOWNLOAD_BASE_URL",
        ] {
            let error = settings
                .apply(
                    &KindSettingsSetParams {
                        env: env(&[(name, SECRET)]),
                        ..change()
                    },
                    &decl(),
                )
                .unwrap_err();
            assert_eq!(error, SettingsError::DangerousName(name.to_owned()));
            let message = error.to_string();
            assert!(
                message.contains(name) && !message.contains(SECRET),
                "{message}"
            );
        }
        assert!(settings.is_empty(), "nothing was stored");
    }

    #[test]
    fn debug_and_the_view_show_names_and_never_values() {
        let settings = StandingSettings {
            program: Some("fake".to_owned()),
            args: Vec::new(),
            env: env(&[("API_TOKEN", SECRET)]),
            options: BTreeMap::new(),
        };
        let shown = format!("{settings:?}");
        assert!(
            shown.contains("API_TOKEN") && !shown.contains(SECRET),
            "{shown}"
        );
        let view = serde_json::to_string(&settings.view("fake")).unwrap();
        assert!(
            view.contains("API_TOKEN") && !view.contains(SECRET),
            "{view}"
        );
    }

    #[test]
    fn the_store_keeps_settings_and_removes_empty_ones() {
        let store = KindSettingsStore::in_memory();
        let timeout = Duration::from_secs(5);
        assert!(store.load_bounded("fake", timeout).unwrap().is_empty());
        store
            .update::<super::ProviderError>("fake", |settings| {
                settings.args = vec!["--x".to_owned()];
                Ok(())
            })
            .unwrap();
        assert_eq!(store.load_bounded("fake", timeout).unwrap().args, ["--x"]);
        store
            .update::<super::ProviderError>("fake", |settings| {
                settings.args.clear();
                Ok(())
            })
            .unwrap();
        assert!(
            !store.remove("fake").unwrap(),
            "empty settings were removed, not stored"
        );
    }
}
