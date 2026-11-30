//! Permission classes, principals, and the one check every request passes through (ADR 0002, 0041, extensions.md section 9).

use std::fmt;
use std::sync::Arc;

use massorca_protocol::methods::devices::scopes;
use massorca_protocol::{ErrorBody, codes};

/// What a method needs (`read`, `workspace`, `host-admin` in ADR 0002; `device-admin` in 0041).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Read,
    Workspace,
    HostAdmin,
    DeviceAdmin,
}

impl Permission {
    const ALL: [Self; 4] = [
        Self::Read,
        Self::Workspace,
        Self::HostAdmin,
        Self::DeviceAdmin,
    ];

    /// The wire name of the class.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => scopes::READ,
            Self::Workspace => scopes::WORKSPACE,
            Self::HostAdmin => scopes::HOST_ADMIN,
            Self::DeviceAdmin => scopes::DEVICE_ADMIN,
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Read => 1,
            Self::Workspace => 2,
            Self::HostAdmin => 4,
            Self::DeviceAdmin => 8,
        }
    }
}

/// A set of permission classes: what a paired device holds.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Scopes(u8);

impl Scopes {
    /// What a device gets by default: `read` and `workspace`.
    pub const STANDARD: Self = Self(1 | 2);
    /// What `--admin` adds the administrative classes to.
    pub const ADMIN: Self = Self(1 | 2 | 4 | 8);

    pub const fn contains(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    /// The wire names, in a fixed order.
    pub fn names(self) -> Vec<String> {
        Permission::ALL
            .into_iter()
            .filter(|permission| self.contains(*permission))
            .map(|permission| permission.as_str().to_owned())
            .collect()
    }

    /// Reads stored wire names. Names this build does not know grant nothing.
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Self {
        let bits = Permission::ALL
            .into_iter()
            .filter(|permission| {
                names
                    .iter()
                    .any(|name| name.as_ref() == permission.as_str())
            })
            .fold(0, |bits, permission| bits | permission.bit());
        Self(bits)
    }
}

impl fmt::Debug for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// The agent run a local connection proved with its run token (decision 0191).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunScope {
    pub session: Arc<str>,
    pub workspace: Arc<str>,
    pub project: Arc<str>,
}

/// Who is calling: the local owner of the profile, a paired network device, or an agent run on the owner's pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Principal {
    Owner,
    Device {
        id: Arc<str>,
        scopes: Scopes,
    },
    /// Holds every class, as the owner does (no per-device tiers); [`require_run_scope`] keeps what it creates inside
    /// its own project, and a run's children get no vault grant.
    Run(RunScope),
}

impl Principal {
    pub(crate) fn holds(&self, permission: Permission) -> bool {
        match self {
            Self::Owner | Self::Run(_) => true,
            Self::Device { scopes, .. } => scopes.contains(permission),
        }
    }

    /// The device id, for a device principal.
    pub fn device_id(&self) -> Option<&str> {
        match self {
            Self::Owner | Self::Run(_) => None,
            Self::Device { id, .. } => Some(id),
        }
    }

    /// The run, for a connection made from inside an agent run.
    pub fn run(&self) -> Option<&RunScope> {
        match self {
            Self::Run(run) => Some(run),
            Self::Owner | Self::Device { .. } => None,
        }
    }

    /// The classes this principal holds, as wire names.
    pub fn scope_names(&self) -> Vec<String> {
        match self {
            Self::Owner | Self::Run(_) => Scopes::ADMIN.names(),
            Self::Device { scopes, .. } => scopes.names(),
        }
    }
}

/// Refuses an agent run creating or starting something in `project` (`None`: in no project) unless that is the run's own
/// project (decision 0191). Every other principal passes. The refusal says what the run may do instead, so it does not
/// retry blindly.
pub fn require_run_scope(
    principal: &Principal,
    method: &str,
    project: Option<&str>,
) -> Result<(), ErrorBody> {
    let Some(run) = principal.run() else {
        return Ok(());
    };
    if project == Some(&*run.project) {
        return Ok(());
    }
    let target = match project {
        Some(project) => format!("project {project}"),
        None => "no project".to_owned(),
    };
    let mut error = ErrorBody::new(
        codes::PERMISSION_RUN_SCOPE,
        format!(
            "{method} from agent run {session} may act only in its own project {own}, not in {target}; use your own \
             workspace {workspace} or another workspace of project {own}, or ask the owner to do this from their own client",
            session = run.session,
            own = run.project,
            workspace = run.workspace,
        ),
    );
    error.data = Some(serde_json::json!({
        "session": &*run.session,
        "workspace": &*run.workspace,
        "project": &*run.project,
        "requested_project": project,
    }));
    Err(error)
}

/// The single permission check. Handlers take the principal from their request context and never look at the connection.
pub fn authorize(principal: &Principal, permission: Permission) -> Result<(), ErrorBody> {
    if principal.holds(permission) {
        Ok(())
    } else {
        let who = match principal {
            Principal::Owner => "the owner".to_owned(),
            Principal::Device { id, .. } => format!("device {id}"),
            Principal::Run(run) => format!("agent run {}", run.session),
        };
        Err(ErrorBody::new(
            codes::PERMISSION_DENIED,
            format!("{who} may not use {}", permission.as_str()),
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The principal of a run of session `run-1` in workspace `ws-1` of project `proj-1`.
    pub(crate) fn run_principal() -> Principal {
        Principal::Run(RunScope {
            session: Arc::from("run-1"),
            workspace: Arc::from("ws-1"),
            project: Arc::from("proj-1"),
        })
    }

    #[test]
    fn a_run_holds_every_class_as_the_owner_does() {
        let run = run_principal();
        for permission in Permission::ALL {
            assert!(authorize(&run, permission).is_ok(), "{permission:?}");
        }
        assert_eq!(run.scope_names(), Principal::Owner.scope_names());
        assert_eq!(run.device_id(), None);
    }

    #[test]
    fn a_run_acts_only_in_its_own_project() {
        let run = run_principal();
        assert!(require_run_scope(&run, "agent.start", Some("proj-1")).is_ok());

        let refused = require_run_scope(&run, "agent.start", Some("proj-2")).unwrap_err();
        assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            refused.message.contains("agent.start"),
            "{}",
            refused.message
        );
        assert!(refused.message.contains("proj-2"), "{}", refused.message);
        assert!(
            refused.message.contains("workspace ws-1") && refused.message.contains("owner"),
            "the refusal names what the run may do instead: {}",
            refused.message
        );
        let data = refused.data.expect("data");
        assert_eq!(data["project"], "proj-1");
        assert_eq!(data["workspace"], "ws-1");
        assert_eq!(data["requested_project"], "proj-2");

        let nowhere = require_run_scope(&run, "agent.start", None).unwrap_err();
        assert_eq!(nowhere.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            nowhere.message.contains("no project"),
            "{}",
            nowhere.message
        );
    }

    #[test]
    fn the_owner_and_devices_are_never_scoped_to_a_project() {
        let device = Principal::Device {
            id: Arc::from("phone"),
            scopes: Scopes::STANDARD,
        };
        for principal in [Principal::Owner, device] {
            assert!(require_run_scope(&principal, "agent.start", Some("proj-2")).is_ok());
            assert!(require_run_scope(&principal, "agent.start", None).is_ok());
        }
    }
}
