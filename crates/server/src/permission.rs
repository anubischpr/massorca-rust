//! Permission classes, principals, and the one check every request passes through (ADR 0002, 0041, extensions.md section 9).

use std::fmt;
use std::sync::Arc;

use massorca_core_agents::RunIdentity;
use massorca_protocol::methods::devices::scopes;
use massorca_protocol::{ErrorBody, codes};

mod board_place;
mod list_scope;
mod run_guard;

pub(crate) use board_place::{BoardPlace, board_place, linked_place, run_own_team};
pub(crate) use list_scope::{
    automations_in_scope, scope_project_list, scope_terminal_list, scope_workspace_list,
};
pub(crate) use run_guard::guard_run;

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

/// Who is calling: the local owner of the profile, a paired network device, or an agent run on the owner's pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Principal {
    Owner,
    Device {
        id: Arc<str>,
        scopes: Scopes,
    },
    /// Holds every class, as the owner does (no per-device tiers); the run guard keeps what it touches inside its scope
    /// and refuses host-wide vault and device operations (decision 0191).
    Run(Arc<RunIdentity>),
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
    pub fn run(&self) -> Option<&Arc<RunIdentity>> {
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

/// Refuses an agent run acting in `workspace` of `project` outside its scope (decision 0191): its project, or only its own
/// workspace when that project is a shared container. `None` names no place, which is outside every scope. Every other
/// principal passes. The refusal says what the run may do instead, so it does not retry blindly.
pub fn require_run_scope(
    principal: &Principal,
    method: &str,
    workspace: Option<&str>,
    project: Option<&str>,
) -> Result<(), ErrorBody> {
    match principal.run() {
        Some(run) if !run.permits(workspace, project) => {
            Err(ErrorBody::from(run.refusal(method, project)))
        }
        _ => Ok(()),
    }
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

    /// A run of session `run-1` in workspace `ws-1` of project `proj-1`, scoped to that project.
    pub(crate) fn run_principal() -> Principal {
        Principal::Run(Arc::new(RunIdentity {
            session: "run-1".to_owned(),
            workspace: "ws-1".to_owned(),
            project: "proj-1".to_owned(),
            workspace_only: false,
        }))
    }

    /// A run in a conversation or a team folder, scoped to its workspace `ws-1`.
    pub(crate) fn contained_run_principal() -> Principal {
        Principal::Run(Arc::new(RunIdentity {
            session: "run-1".to_owned(),
            workspace: "ws-1".to_owned(),
            project: "proj-1".to_owned(),
            workspace_only: true,
        }))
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
        assert!(require_run_scope(&run, "agent.start", Some("ws-9"), Some("proj-1")).is_ok());

        let refused =
            require_run_scope(&run, "agent.start", Some("ws-2"), Some("proj-2")).unwrap_err();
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

        let nowhere = require_run_scope(&run, "agent.start", None, None).unwrap_err();
        assert_eq!(nowhere.code, codes::PERMISSION_RUN_SCOPE);
    }

    #[test]
    fn a_run_in_a_shared_container_acts_only_in_its_own_workspace() {
        let run = contained_run_principal();
        assert!(require_run_scope(&run, "terminal.create", Some("ws-1"), Some("proj-1")).is_ok());
        let refused =
            require_run_scope(&run, "terminal.create", Some("ws-2"), Some("proj-1")).unwrap_err();
        assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            refused.message.contains("its own workspace ws-1"),
            "{}",
            refused.message
        );
        // A project-wide request, such as a new workspace, is outside a single workspace.
        assert!(require_run_scope(&run, "workspace.create", None, Some("proj-1")).is_err());
    }

    #[test]
    fn the_owner_and_devices_are_never_scoped() {
        let device = Principal::Device {
            id: Arc::from("phone"),
            scopes: Scopes::STANDARD,
        };
        for principal in [Principal::Owner, device] {
            assert!(
                require_run_scope(&principal, "agent.start", Some("w"), Some("proj-2")).is_ok()
            );
            assert!(require_run_scope(&principal, "agent.start", None, None).is_ok());
        }
    }
}
