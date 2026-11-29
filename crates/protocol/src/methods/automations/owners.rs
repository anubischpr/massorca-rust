//! Automation owners (AUTO-08, capability `automation-owners/1`): the host each automation belongs to, the owner a
//! client echoes on a run or an edit, and the text token the CLI prints and takes back.

use serde::{Deserialize, Serialize};

/// The host selector of an owner. A kind this build does not know decodes as `Unknown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationOwnerHost {
    /// The host that runs the service keeping the automation.
    ThisHost,
    /// An SSH target, by its stable id, at the registration `generation` the owner was captured at.
    Ssh {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<i64>,
    },
    /// A value from a newer peer that this build does not know. A service also sends it for an ambiguous owner whose
    /// stored host it cannot read.
    #[serde(other)]
    Unknown,
}

/// Who keeps and runs an automation: the service (`authority`, its host id) and the host it runs on. `revision` rises
/// each time the owner changes or is adopted again, so a client that echoes a stale one is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationOwner {
    pub authority: String,
    pub host: AutomationOwnerHost,
    pub revision: i64,
}

impl AutomationOwner {
    /// The text form: `<authority>/this_host/<revision>`, `<authority>/ssh/<target>/<generation or ->/<revision>` or
    /// `<authority>/unknown/<revision>`. `%` and `/` inside the authority and the target are written `%25` and `%2F`, so
    /// every owner reads back with [`Self::parse_token`].
    pub fn token(&self) -> String {
        let authority = escape(&self.authority);
        match &self.host {
            AutomationOwnerHost::ThisHost => format!("{authority}/this_host/{}", self.revision),
            AutomationOwnerHost::Ssh { target, generation } => format!(
                "{authority}/ssh/{}/{}/{}",
                escape(target),
                generation.map_or_else(|| "-".to_owned(), |generation| generation.to_string()),
                self.revision
            ),
            AutomationOwnerHost::Unknown => format!("{authority}/unknown/{}", self.revision),
        }
    }

    /// Reads [`Self::token`]'s form; `None` for anything else.
    pub fn parse_token(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split('/').collect();
        let (authority, host, revision) = match parts.as_slice() {
            [authority, "this_host", revision] => {
                (*authority, AutomationOwnerHost::ThisHost, *revision)
            }
            [authority, "unknown", revision] => {
                (*authority, AutomationOwnerHost::Unknown, *revision)
            }
            [authority, "ssh", target, generation, revision] if !target.is_empty() => {
                let generation = match *generation {
                    "-" => None,
                    number => Some(number.parse().ok()?),
                };
                let host = AutomationOwnerHost::Ssh {
                    target: unescape(target)?,
                    generation,
                };
                (*authority, host, *revision)
            }
            _ => return None,
        };
        if authority.is_empty() {
            return None;
        }
        Some(Self {
            authority: unescape(authority)?,
            host,
            revision: revision.parse().ok()?,
        })
    }
}

fn escape(text: &str) -> String {
    text.replace('%', "%25").replace('/', "%2F")
}

/// Undoes [`escape`]; `None` for a `%` that starts neither `%25` nor `%2F`.
fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let escaped = rest.get(at..at + 3)?;
        out.push(match escaped {
            "%25" => '%',
            "%2F" | "%2f" => '/',
            _ => return None,
        });
        rest = &rest[at + 3..];
    }
    out.push_str(rest);
    Some(out)
}

/// Whether an automation may run. A value this build does not know decodes as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationOwnerState {
    /// Its owner is known and current.
    Owned,
    /// Its host is gone or changed; it never runs until adopted again.
    Orphan,
    /// Its owner fields contradict each other; it never runs.
    Ambiguous,
    /// A value from a newer peer that this build does not know. A service sends it only for a stored state it does not
    /// know.
    #[serde(other)]
    Unknown,
}

/// An automation's owner and its classification. `reason_code` and `reason` say why one is not owned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationOwnership {
    pub owner: AutomationOwner,
    pub state: AutomationOwnerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `automation.run_now`. An older client sends only `automation`; the service then checks against the owner
/// it has now, as if the client had echoed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRunNowParams {
    /// The automation, by id or exact name.
    pub automation: String,
    /// The owner the client saw (capability `automation-owners/1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_owner: Option<AutomationOwner>,
}

/// Params of `automation.enable`, `automation.disable` and `automation.rm`: an [`AutomationRef`](super::AutomationRef)
/// with the owner the client saw. An older client sends only `automation`; the service then checks against the owner it
/// has now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationFencedRef {
    /// The automation, by id or exact name.
    pub automation: String,
    /// The owner the client saw (capability `automation-owner-fence/1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_owner: Option<AutomationOwner>,
}
