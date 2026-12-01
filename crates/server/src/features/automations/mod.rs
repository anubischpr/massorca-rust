//! Scheduled automations: their definitions (decision 0123), `automation.create`, `list`, `show`, `update`, `rm`,
//! `enable` and `disable` under capability `automations/1`; and their runs (decision 0125): the timer, the agent launch,
//! completion, `automation.run_now` and `automation.runs` under capability `automation-runs/1`. Where runs work is a
//! destination (decision 0127), under capability `automation-destinations/1`. Each automation's owner host, its orphans and
//! the fence of a run or an edit (AUTO-08) are under capability `automation-owners/1`; the fence of an enable, a
//! disable or a removal under `automation-owner-fence/1`.

pub(super) mod commands;

mod calls;
mod completion;
mod definition;
mod destination;
mod launch;
mod launch_options;
mod occurrences;
mod ownership;
mod run_calls;
mod runs;
mod selectors;
mod timer;
mod view;

pub(crate) use occurrences::{done_runs, upcoming_runs};
pub(crate) use timer::follow_automations;

use massorca_protocol::capabilities;
use massorca_protocol::methods::automations;

use massorca_protocol::ErrorBody;

use crate::context::Registries;
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::{Permission, Principal, require_run_scope};
use crate::registry::RegistrationHandle;

/// An agent run may create, edit, enable or run now only an automation of its own project, since each starts agents
/// there (decision 0191). An automation whose project was removed is in none.
fn run_scope(principal: &Principal, method: &str, project: Option<&str>) -> Result<(), ErrorBody> {
    require_run_scope(principal, method, None, project)
}

/// Registers the automations capability and its methods. Reading is `read`; changing a definition is `workspace`,
/// as for routines, since a definition starts agents in a project.
pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::AUTOMATIONS;
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(
            Owner::Core,
            automations::LIST,
            cap,
            Permission::Read,
            calls::list,
        )?,
        methods.register(
            Owner::Core,
            automations::SHOW,
            cap,
            Permission::Read,
            calls::show,
        )?,
        methods.register(
            Owner::Core,
            automations::CREATE,
            cap,
            Permission::Workspace,
            calls::create,
        )?,
        methods.register(
            Owner::Core,
            automations::UPDATE,
            cap,
            Permission::Workspace,
            calls::update,
        )?,
        methods.register(
            Owner::Core,
            automations::REMOVE,
            cap,
            Permission::Workspace,
            calls::remove,
        )?,
        methods.register(
            Owner::Core,
            automations::ENABLE,
            cap,
            Permission::Workspace,
            calls::enable,
        )?,
        methods.register(
            Owner::Core,
            automations::DISABLE,
            cap,
            Permission::Workspace,
            calls::disable,
        )?,
        registries
            .capabilities
            .register(capabilities::AUTOMATION_RUNS, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::AUTOMATION_DESTINATIONS, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::AUTOMATION_LAUNCH, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::AUTOMATION_OWNERS, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::AUTOMATION_OWNER_FENCE, Owner::Core)?,
        methods.register(
            Owner::Core,
            automations::RUN_NOW,
            capabilities::AUTOMATION_RUNS,
            Permission::Workspace,
            run_calls::run_now,
        )?,
        methods.register(
            Owner::Core,
            automations::RUNS,
            capabilities::AUTOMATION_RUNS,
            Permission::Read,
            run_calls::runs,
        )?,
    ])
}

#[cfg(test)]
mod tests {
    use massorca_protocol::codes;
    use massorca_protocol::methods::automations;

    use super::run_scope;
    use crate::permission::Principal;
    use crate::permission::tests::run_principal;

    #[test]
    fn a_run_runs_and_edits_only_the_automations_of_its_own_project() {
        let run = run_principal();
        for method in [
            automations::RUN_NOW,
            automations::CREATE,
            automations::UPDATE,
            automations::ENABLE,
        ] {
            assert!(run_scope(&run, method, Some("proj-1")).is_ok(), "{method}");
            let refused = run_scope(&run, method, Some("proj-2")).unwrap_err();
            assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE, "{method}");
            assert!(refused.message.starts_with(method), "{}", refused.message);
            // An automation whose project was removed belongs to no project.
            assert!(run_scope(&run, method, None).is_err(), "{method}");
            assert!(run_scope(&Principal::Owner, method, Some("proj-2")).is_ok());
        }
    }
}
