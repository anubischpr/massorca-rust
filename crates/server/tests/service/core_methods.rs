//! Core methods: identity, dispatch errors, parameter decoding, registration rules and the command table.

use std::collections::HashSet;

use massorca_protocol::methods::config::ConfigList;
use massorca_protocol::methods::skill_placement as placement;
use massorca_protocol::methods::{
    agents, config, events, extension_points, extensions, hosted_services, orchestration, projects,
    service, skills, workspaces,
};
use massorca_protocol::{ErrorBody, PROTOCOL_VERSION, capabilities, codes};
use massorca_server::{
    MethodError, MethodInfo, Owner, Permission, RegistrationError, RequestCtx, core_commands,
};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::common::{SERVER_VERSION, connect, echo, remote_code, start, stop, temp_home};

/// Every method of the Phase 1 surface.
const PHASE1_METHODS: &[&str] = &[
    service::INFO,
    service::SHUTDOWN,
    events::SUBSCRIBE,
    config::GET,
    config::SET,
    config::LIST,
    config::RESET,
    projects::ADD,
    projects::LIST,
    projects::SHOW,
    projects::INSPECT,
    projects::REMOVE,
    workspaces::CREATE,
    workspaces::LIST,
    workspaces::SHOW,
    workspaces::REMOVE,
];

/// Phase 2 terminal methods (decision 0035).
const DEVICE_METHODS: &[&str] = &[
    "device.list",
    "device.revoke",
    "device.forget",
    "device.grant",
    "device.whoami",
    "pairing.create",
    "network.status",
];

const TERMINAL_METHODS: &[&str] = &[
    "terminal.create",
    "terminal.list",
    "terminal.show",
    "terminal.attach",
    "terminal.input",
    "terminal.resize",
    "terminal.kill",
    "terminal.close",
];

/// The agent methods this build registers (capability `agents/1`).
const AGENT_METHODS: &[&str] = &[
    "agent.kinds",
    "agent.start",
    "agent.list",
    "agent.show",
    "agent.stop",
    "agent.forget",
    "agent.hook",
    "agent.watch",
    "agent.delegate",
    "agent.tree",
    "agent.set_options",
    "agent.bring_back",
    "agent.credentials.import",
    "agent.credentials.show",
    "agent.credentials.remove",
    "agent.settings.get",
    "agent.settings.set",
    "agent.settings.clear",
];

/// The Bot Teams methods this build registers (capability `teams/1`).
const TEAM_METHODS: &[&str] = &[
    "team.create",
    "team.list",
    "team.show",
    "team.update",
    "team.rm",
    "team.bot_list",
    "team.bot_add",
    "team.bot_update",
    "team.bot_rm",
    "team.project_list",
    "team.project_add",
    "team.project_update",
    "team.project_rm",
    "team.board",
    "team.memory_list",
    "team.memory_add",
    "team.memory_rm",
    "task.create",
    "task.list",
    "task.show",
    "task.update",
    "task.start",
    "task.done",
    "task.reopen",
    "task.stop",
    "task.rm",
    "team.swarm_show",
    "team.swarm_config_update",
    "team.system_role_list",
    "team.system_role_update",
    "team.mission_list",
    "team.mission_show",
    "team.mission_cancel",
    "team.swarm_worker_list",
    "team.swarm_escalate",
    "team.swarm_bring_back",
];

/// The extension methods this build registers (capability `extensions/1`).
const EXTENSION_METHODS: &[(&str, Permission)] = &[
    (extensions::LIST, Permission::Read),
    (extensions::GET, Permission::Read),
    (extensions::CATALOGUE, Permission::Read),
    (extensions::INSPECT, Permission::Read),
    (extensions::ASSET, Permission::Read),
    (extensions::INSTALL, Permission::HostAdmin),
    (extensions::SET_ENABLED, Permission::HostAdmin),
    (extensions::REMOVE, Permission::HostAdmin),
    (extensions::UPDATE, Permission::HostAdmin),
];

/// The extension methods behind their own capability, with that capability and permission.
const OWN_CAPABILITY_METHODS: &[(&str, &str, Permission)] = &[
    (
        extensions::ROLLBACK,
        capabilities::EXTENSIONS_ROLLBACK,
        Permission::HostAdmin,
    ),
    (
        extensions::LOG,
        capabilities::EXTENSIONS_LOG,
        Permission::Read,
    ),
    (
        extensions::PROGRAM_UPDATE_REVIEW,
        capabilities::EXTENSIONS_PROGRAMS,
        Permission::Read,
    ),
    (
        extensions::PROGRAM_UPDATE,
        capabilities::EXTENSIONS_PROGRAMS,
        Permission::HostAdmin,
    ),
    (
        extensions::PROGRAM_REINSTALL_REVIEW,
        capabilities::EXTENSIONS_REINSTALL,
        Permission::Read,
    ),
    (
        extensions::PROGRAM_REINSTALL,
        capabilities::EXTENSIONS_REINSTALL,
        Permission::HostAdmin,
    ),
    (
        extension_points::POINTS,
        capabilities::EXTENSION_POINTS,
        Permission::Read,
    ),
    // A kind's standing launch settings choose what every run of it executes (decision 0174).
    (
        agents::SETTINGS_GET,
        capabilities::AGENT_SETTINGS,
        Permission::HostAdmin,
    ),
    (
        agents::SETTINGS_SET,
        capabilities::AGENT_SETTINGS,
        Permission::HostAdmin,
    ),
    (
        agents::SETTINGS_CLEAR,
        capabilities::AGENT_SETTINGS,
        Permission::HostAdmin,
    ),
];

/// The skill methods this build registers: discovery (`skills/1`), and placement (`skills-place/1`, where the writes need
/// host administration and the preview and the list only read).
const SKILL_METHODS: [(&str, &str, Permission); 6] = [
    (
        placement::AGENTS,
        capabilities::SKILLS_PLACE_SCOPES,
        Permission::HostAdmin,
    ),
    (skills::DISCOVER, capabilities::SKILLS, Permission::Read),
    (
        placement::PREVIEW,
        capabilities::SKILLS_PLACE,
        Permission::Read,
    ),
    (
        placement::PLACE,
        capabilities::SKILLS_PLACE,
        Permission::HostAdmin,
    ),
    (
        placement::UNPLACE,
        capabilities::SKILLS_PLACE,
        Permission::HostAdmin,
    ),
    (
        placement::MANAGED,
        capabilities::SKILLS_PLACE,
        Permission::Read,
    ),
];

/// The hosted-service methods (capability `services/1`); writes take the class `secret.set` takes.
const SERVICE_METHODS: [(&str, Permission); 3] = [
    (hosted_services::STATUS, Permission::Read),
    (hosted_services::CONNECT, Permission::HostAdmin),
    (hosted_services::DISCONNECT, Permission::HostAdmin),
];

/// The orchestration methods (`orchestration/1`, `orchestration/2`, `teamwork/1`, decisions 0190 & 0259): every mutation needs `workspace`.
const ORCHESTRATION_METHODS: [(&str, &str, Permission); 29] = [
    (
        orchestration::RUN_CREATE,
        capabilities::ORCHESTRATION,
        Permission::Workspace,
    ),
    (
        orchestration::RUN_USE,
        capabilities::ORCHESTRATION,
        Permission::Workspace,
    ),
    (
        orchestration::RUN_CURRENT,
        capabilities::ORCHESTRATION,
        Permission::Read,
    ),
    (
        orchestration::RUN_LIST,
        capabilities::ORCHESTRATION,
        Permission::Read,
    ),
    (
        orchestration::RUN_SHOW,
        capabilities::ORCHESTRATION,
        Permission::Read,
    ),
    (
        orchestration::RUN_PHASE,
        capabilities::TEAMWORK,
        Permission::Workspace,
    ),
    (
        orchestration::RUN_CONFIG,
        capabilities::TEAMWORK,
        Permission::Workspace,
    ),
    (
        orchestration::MILESTONE_CREATE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::MILESTONE_LIST,
        capabilities::ORCHESTRATION_V2,
        Permission::Read,
    ),
    (
        orchestration::MILESTONE_UPDATE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::TASK_CREATE,
        capabilities::ORCHESTRATION,
        Permission::Workspace,
    ),
    (
        orchestration::TASK_LIST,
        capabilities::ORCHESTRATION,
        Permission::Read,
    ),
    (
        orchestration::TASK_UPDATE,
        capabilities::ORCHESTRATION,
        Permission::Workspace,
    ),
    (
        orchestration::MESSAGE_SEND,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::MESSAGE_LIST,
        capabilities::ORCHESTRATION_V2,
        Permission::Read,
    ),
    (
        orchestration::MESSAGE_ACK,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::WORKER_DONE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::ASK,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::GATE_CREATE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::GATE_LIST,
        capabilities::ORCHESTRATION_V2,
        Permission::Read,
    ),
    (
        orchestration::GATE_RESOLVE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::ARTIFACT_WRITE,
        capabilities::ORCHESTRATION_V2,
        Permission::Workspace,
    ),
    (
        orchestration::ARTIFACT_READ,
        capabilities::ORCHESTRATION_V2,
        Permission::Read,
    ),
    (
        orchestration::ARTIFACT_LIST,
        capabilities::ORCHESTRATION_V2,
        Permission::Read,
    ),
    (
        orchestration::DISPATCH,
        capabilities::TEAMWORK,
        Permission::Workspace,
    ),
    (
        orchestration::DISPATCH_LIST,
        capabilities::TEAMWORK,
        Permission::Read,
    ),
    (
        orchestration::ROTATE,
        capabilities::TEAMWORK,
        Permission::Workspace,
    ),
    (
        orchestration::REQUEST_SHOW,
        capabilities::ORCHESTRATION,
        Permission::Read,
    ),
    (
        orchestration::RESET,
        capabilities::ORCHESTRATION,
        Permission::Workspace,
    ),
];

/// The CLI command paths the command table must offer (every subcommand except `service run` and `ext`).
const CLI_COMMAND_IDS: &[&str] = &[
    "marketplace.services.list",
    "marketplace.services.connect",
    "marketplace.services.disconnect",
    "service.info",
    "service.status",
    "service.stop",
    "service.restart",
    "settings.get",
    "settings.set",
    "settings.list",
    "settings.reset",
    "project.add",
    "project.clone",
    "project.list",
    "project.show",
    "project.inspect",
    "project.init-git",
    "project.rm",
    "project.set-base",
    "project.update",
    "project.scripts",
    "project.trust-scripts",
    "workspace.create",
    "workspace.list",
    "workspace.show",
    "workspace.current",
    "workspace.rm",
    "workspace.update",
    "workspace.check",
    "secret.status",
    "secret.list",
    "secret.set",
    "secret.link",
    "secret.unlink",
    "secret.remove",
    "secret.request",
    "secret.requests",
    "secret.decline",
    "secret.reset-key",
    "agent-context",
    "usage",
    "orchestration.run-create",
    "orchestration.run-use",
    "orchestration.run-current",
    "orchestration.run-list",
    "orchestration.run-show",
    "orchestration.run-phase",
    "orchestration.milestone-create",
    "orchestration.milestone-list",
    "orchestration.milestone-update",
    "orchestration.task-create",
    "orchestration.task-list",
    "orchestration.task-update",
    "orchestration.dispatch",
    "orchestration.dispatch-list",
    "orchestration.rotate",
    "orchestration.message-send",
    "orchestration.message-list",
    "orchestration.message-ack",
    "orchestration.worker-done",
    "orchestration.ask",
    "orchestration.gate-create",
    "orchestration.gate-list",
    "orchestration.gate-resolve",
    "orchestration.artifact-write",
    "orchestration.artifact-read",
    "orchestration.artifact-list",
    "orchestration.request-show",
    "orchestration.reset",
    "teamwork.start",
    "teamwork.status",
    "teamwork.pause",
    "teamwork.resume",
    "teamwork.cancel",
    "teamwork.gates",
    "teamwork.approve",
    "teamwork.board",
    "teamwork.rotate",
    "teamwork.config",
];

#[tokio::test]
async fn service_info_reports_the_profile_the_process_and_the_capabilities() {
    let home = temp_home();
    let running = start(home.path(), "alpha").await;
    let client = connect(home.path(), "alpha").await;

    let info = client.service_info().await.expect("service.info answers");
    assert_eq!(info.version, SERVER_VERSION);
    assert_eq!(info.protocol, PROTOCOL_VERSION);
    assert_eq!(info.profile, "alpha");
    assert_eq!(info.pid, std::process::id());
    assert!(info.started_at_ms > 0);
    assert_eq!(info.capabilities, client.welcome().capabilities);
    assert_eq!(running.info().profile, "alpha");
    stop(running).await;
}

#[tokio::test]
async fn an_unknown_method_is_refused_with_method_not_found() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let error = client
        .call::<_, Value>("nothing.here", &Value::Null)
        .await
        .expect_err("there is no such method");
    assert_eq!(remote_code(&error), codes::METHOD_NOT_FOUND);
    stop(running).await;
}

#[tokio::test]
async fn params_that_do_not_decode_are_refused_with_invalid_params() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let error = client
        .call::<_, Value>(config::GET, &json!({"owner": 5}))
        .await
        .expect_err("owner must be text, and key is missing");
    assert_eq!(remote_code(&error), codes::REQUEST_INVALID_PARAMS);
    let error = client
        .call::<_, Value>(config::SET, &json!({"key": "workspaces.default_root"}))
        .await
        .expect_err("set needs a value");
    assert_eq!(remote_code(&error), codes::REQUEST_INVALID_PARAMS);
    stop(running).await;
}

#[tokio::test]
async fn null_params_decode_as_an_empty_object() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let list: ConfigList = client
        .call(config::LIST, &Value::Null)
        .await
        .expect("config.list takes no params, so null is fine");
    assert!(!list.values.is_empty());
    let error = client
        .call::<_, Value>(config::GET, &Value::Null)
        .await
        .expect_err("config.get needs a key even when params are null");
    assert_eq!(remote_code(&error), codes::REQUEST_INVALID_PARAMS);
    stop(running).await;
}

#[tokio::test]
async fn core_may_not_define_extension_methods_and_extensions_must_use_the_prefix() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let methods = &running.registries().methods;
    let demo = Owner::Extension("demo".to_owned());

    let reserved = methods
        .register(
            Owner::Core,
            "ext.core.thing",
            capabilities::SERVICE,
            Permission::Read,
            echo,
        )
        .expect_err("core may not define ext. methods");
    assert!(
        matches!(reserved, MethodError::ReservedPrefix { .. }),
        "got {reserved:?}"
    );
    let unprefixed = methods
        .register(demo.clone(), "demo.thing", "demo/1", Permission::Read, echo)
        .expect_err("an extension method must use ext.");
    assert!(
        matches!(unprefixed, MethodError::ExtensionPrefixMissing { .. }),
        "got {unprefixed:?}"
    );
    let _accepted = methods
        .register(demo, "ext.demo.thing", "demo/1", Permission::Read, echo)
        .expect("an extension may use its prefix");
    stop(running).await;
}

/// `extension.` and `extensions.` are core's own names: only the exact prefix `ext.` is reserved.
#[tokio::test]
async fn core_methods_named_extension_are_not_under_the_reserved_prefix() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let methods = &running.registries().methods;

    let _core = methods
        .register(
            Owner::Core,
            "extension.probe",
            capabilities::SERVICE,
            Permission::Read,
            echo,
        )
        .expect("core may use the extension. name");
    let wrong_owner = methods
        .register(
            Owner::Extension("demo".to_owned()),
            "extensions.thing",
            "demo/1",
            Permission::Read,
            echo,
        )
        .expect_err("an extension still needs ext.");
    assert!(
        matches!(wrong_owner, MethodError::ExtensionPrefixMissing { .. }),
        "got {wrong_owner:?}"
    );
    for &(method, permission) in EXTENSION_METHODS {
        let info = methods
            .methods()
            .into_iter()
            .find(|info| info.method == method)
            .unwrap_or_else(|| panic!("{method} is registered"));
        assert_eq!(info.owner, Owner::Core, "{method}");
        assert_eq!(info.capability, capabilities::EXTENSIONS, "{method}");
        assert_eq!(info.permission, permission, "{method}");
    }
    for &(method, capability, permission) in OWN_CAPABILITY_METHODS {
        let info = methods
            .methods()
            .into_iter()
            .find(|info| info.method == method)
            .unwrap_or_else(|| panic!("{method} is registered"));
        assert_eq!(info.owner, Owner::Core, "{method}");
        assert_eq!(info.capability, capability, "{method}");
        assert_eq!(info.permission, permission, "{method}");
    }
    for (method, capability, permission) in SKILL_METHODS {
        let info = methods
            .methods()
            .into_iter()
            .find(|info| info.method == method)
            .unwrap_or_else(|| panic!("{method} is registered"));
        assert_eq!(info.owner, Owner::Core, "{method}");
        assert_eq!(info.capability, capability, "{method}");
        assert_eq!(info.permission, permission, "{method}");
    }
    for (method, permission) in SERVICE_METHODS {
        let info = methods
            .methods()
            .into_iter()
            .find(|info| info.method == method)
            .unwrap_or_else(|| panic!("{method} is registered"));
        assert_eq!(info.owner, Owner::Core, "{method}");
        assert_eq!(info.capability, capabilities::SERVICES, "{method}");
        assert_eq!(info.permission, permission, "{method}");
    }
    for (method, capability, permission) in ORCHESTRATION_METHODS {
        let info = methods
            .methods()
            .into_iter()
            .find(|info| info.method == method)
            .unwrap_or_else(|| panic!("{method} is registered"));
        assert_eq!(info.owner, Owner::Core, "{method}");
        assert_eq!(info.capability, capability, "{method}");
        assert_eq!(info.permission, permission, "{method}");
    }
    stop(running).await;
}

#[tokio::test]
async fn a_method_name_can_be_registered_only_once() {
    let home = temp_home();
    let running = start(home.path(), "default").await;

    let duplicate = running
        .registries()
        .methods
        .register(
            Owner::Core,
            service::INFO,
            capabilities::SERVICE,
            Permission::Read,
            echo,
        )
        .expect_err("service.info is already registered");
    assert!(
        matches!(
            duplicate,
            MethodError::Registration(RegistrationError::Duplicate { .. })
        ),
        "got {duplicate:?}"
    );
    stop(running).await;
}

#[tokio::test]
async fn every_core_method_has_a_command_descriptor() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let commands = core_commands();

    let methods: Vec<MethodInfo> = running.registries().methods.methods();
    for info in methods.iter().filter(|info| info.owner == Owner::Core) {
        assert!(
            commands.iter().any(|command| command.method == info.method),
            "no command runs {}",
            info.method
        );
    }
    for method in PHASE1_METHODS
        .iter()
        .chain(TERMINAL_METHODS)
        .chain(DEVICE_METHODS)
        .chain(AGENT_METHODS)
        .chain(TEAM_METHODS)
        .chain(EXTENSION_METHODS.iter().map(|(method, _)| method))
        .chain(SKILL_METHODS.iter().map(|(method, _, _)| method))
        .chain(SERVICE_METHODS.iter().map(|(method, _)| method))
        .chain(ORCHESTRATION_METHODS.iter().map(|(method, _, _)| method))
    {
        assert!(
            commands.iter().any(|command| command.method == *method),
            "no command runs {method}"
        );
    }
    assert!(
        commands.iter().all(|command| methods
            .iter()
            .any(|info| info.owner == Owner::Core && info.method == command.method)),
        "every command runs a registered core method"
    );
    stop(running).await;
}

#[tokio::test]
async fn the_registry_offers_the_core_command_table_under_owner_core() {
    let home = temp_home();
    let running = start(home.path(), "default").await;

    let registered = running.registries().commands.list();
    assert_eq!(registered.len(), core_commands().len());
    assert!(registered.iter().all(|entry| entry.owner == Owner::Core));
    stop(running).await;
}

#[test]
fn command_ids_are_the_cli_paths_and_unique() {
    let commands = core_commands();
    let ids: HashSet<&str> = commands.iter().map(|command| command.id.as_str()).collect();
    assert_eq!(ids.len(), commands.len(), "command ids are unique");
    for &expected in CLI_COMMAND_IDS {
        assert!(
            ids.contains(&expected),
            "no command for `massorca {}`",
            expected.replace('.', " ")
        );
    }
}

/// A handler that panics, so the test can check the request is still answered.
async fn panicking(_ctx: RequestCtx, _params: Value) -> Result<Value, ErrorBody> {
    panic!("a handler bug")
}

#[tokio::test]
async fn a_panicking_handler_is_answered_as_internal_and_the_connection_keeps_working() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    // The handle keeps the method registered for the test's duration.
    let _panicking = running
        .registries()
        .methods
        .register(
            Owner::Core,
            "test.panic",
            capabilities::SERVICE,
            Permission::Read,
            panicking,
        )
        .expect("the method is registered");
    let client = connect(home.path(), "default").await;

    let answer = timeout(
        super::common::REPLY_WAIT,
        client.call::<_, Value>("test.panic", &Value::Null),
    )
    .await
    .expect("the request is answered instead of hanging");
    let error = answer.expect_err("the panicking call fails");
    assert_eq!(remote_code(&error), codes::INTERNAL);

    let info = timeout(
        super::common::REPLY_WAIT,
        client.call::<_, Value>(service::INFO, &Value::Null),
    )
    .await
    .expect("the connection still answers");
    assert!(info.is_ok(), "{info:?}");
    stop(running).await;
}
