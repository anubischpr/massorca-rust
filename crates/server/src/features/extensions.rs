//! `extensions.*` (capability `extensions/1`, decision 0062): list, inspect, install, enable, disable and remove
//! packages. The rules live in `core-extensions`; handlers run its blocking calls on the blocking pool, map its
//! errors onto the protocol codes and publish `extension.*` events after each committed change.
//!
//! The wire types are `massorca_protocol::methods::extensions`. They are built from the service's own serialisable
//! views, so the two shapes cannot drift: a test decodes a real item, review and removal into them.

pub(super) mod commands;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use massorca_core_extensions::git_source::{
    self, DiscoveredGitSkill, GitInspectOutcome, GitStagingDir,
};
use massorca_core_extensions::item::{Item, ItemState};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting,
};
use massorca_core_extensions::skills as core_skills;
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Diagnosis, Error, Extensions};
use massorca_core_store::ProjectComponentKind;
use massorca_protocol::methods::events::{
    TOPIC_CONFIG_CHANGED, TOPIC_EXTENSION_DISABLED, TOPIC_EXTENSION_ENABLED,
    TOPIC_EXTENSION_INSTALLED, TOPIC_EXTENSION_REMOVED,
};
use massorca_protocol::methods::extensions::{
    self, CliPlanState, ExtensionAsset, ExtensionAssetParams, ExtensionEnabled,
    ExtensionInspectParams, ExtensionInstallParams, ExtensionInstalled, ExtensionItem,
    ExtensionList, ExtensionLog, ExtensionRef, ExtensionRemoveParams, ExtensionRemoved,
    ExtensionReview, ExtensionRollbackParams, ExtensionRun, ExtensionSetEnabledParams,
    ExtensionSettingValue, ExtensionSettings, ExtensionSettingsSetParams, ExtensionUpdateParams,
    GitCancelParams, GitCancelResult, GitInspectParams, GitInspectResult,
    GitInstallExtensionParams, GitInstallSkillsParams, GitInstallSkillsResult, GitSkillCandidate,
    ProgramReinstallParams, ProgramReinstallReview, ProgramReinstalled, ProgramUpdateParams,
    ProgramUpdateReview, ProgramUpdated, ProgramUpdatesCheckParams, ProgramUpdatesCheckResult,
};
use massorca_protocol::methods::skill_placement::{PlacementScope, PlacementTarget};
use massorca_protocol::methods::workspaces::WorkspaceState;
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::extension_points::sync_extension_points;
use crate::features::NoParams;
use crate::features::skill_placement::{
    core_agents, record, report_to_wire, run as run_placement, wire_agent,
};
use crate::features::skills::discovery_request;
use crate::features::workspace_domain::{blocking, publish, shared};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, authorize};
use crate::registry::RegistrationHandle;
use crate::store_blocking;

const GIT_STAGING_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_GIT_STAGINGS: usize = 16;

static GIT_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);
static GIT_STAGINGS: LazyLock<Mutex<HashMap<String, StagedGitCheckout>>> =
    LazyLock::new(Mutex::default);

enum StagedGitCheckout {
    Extension {
        staging: GitStagingDir,
        url: String,
        repo_dir: PathBuf,
        created_at: Instant,
    },
    Skills {
        staging: GitStagingDir,
        url: String,
        skills: Vec<DiscoveredGitSkill>,
        created_at: Instant,
    },
}

impl StagedGitCheckout {
    fn created_at(&self) -> Instant {
        match self {
            Self::Extension { created_at, .. } | Self::Skills { created_at, .. } => *created_at,
        }
    }
}

fn next_staging_id() -> String {
    let seq = GIT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("git-stage-{seq}")
}

fn insert_git_staging(entry: StagedGitCheckout) -> String {
    let mut guard = GIT_STAGINGS.lock().unwrap_or_else(PoisonError::into_inner);
    guard.retain(|_, item| item.created_at().elapsed() < GIT_STAGING_TTL);
    while guard.len() >= MAX_GIT_STAGINGS {
        let Some(oldest_key) = guard
            .iter()
            .min_by_key(|(_, item)| item.created_at())
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        guard.remove(&oldest_key);
    }
    let id = next_staging_id();
    guard.insert(id.clone(), entry);
    id
}

fn take_git_staging(staging_id: &str) -> Option<StagedGitCheckout> {
    let mut guard = GIT_STAGINGS.lock().unwrap_or_else(PoisonError::into_inner);
    guard.retain(|_, item| item.created_at().elapsed() < GIT_STAGING_TTL);
    guard.remove(staging_id)
}

fn restore_git_staging(staging_id: String, entry: StagedGitCheckout) {
    let mut guard = GIT_STAGINGS.lock().unwrap_or_else(PoisonError::into_inner);
    guard.insert(staging_id, entry);
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::EXTENSIONS;
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(Owner::Core, extensions::LIST, cap, Permission::Read, list)?,
        methods.register(Owner::Core, extensions::GET, cap, Permission::Read, get)?,
        methods.register(
            Owner::Core,
            extensions::CATALOGUE,
            cap,
            Permission::Read,
            catalogue,
        )?,
        methods.register(
            Owner::Core,
            extensions::INSPECT,
            cap,
            Permission::Read,
            inspect,
        )?,
        methods.register(Owner::Core, extensions::ASSET, cap, Permission::Read, asset)?,
        // Its own capability. The runs are readable, but their output is for a host administrator only.
        registries
            .capabilities
            .register(capabilities::EXTENSIONS_LOG, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::LOG,
            capabilities::EXTENSIONS_LOG,
            Permission::Read,
            log,
        )?,
        // These can run a program on the host, so they need host administration.
        methods.register(
            Owner::Core,
            extensions::INSTALL,
            cap,
            Permission::HostAdmin,
            install,
        )?,
        // Same administration as an install: an update changes the code an installed package runs.
        methods.register(
            Owner::Core,
            extensions::UPDATE,
            cap,
            Permission::HostAdmin,
            update,
        )?,
        // Its own capability, so a client that was not offered it never sends the rollback.
        registries
            .capabilities
            .register(capabilities::EXTENSIONS_ROLLBACK, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::ROLLBACK,
            capabilities::EXTENSIONS_ROLLBACK,
            Permission::HostAdmin,
            rollback,
        )?,
        // Its own capability: an update of a host program runs the vendor's command, so only the run needs administration.
        registries
            .capabilities
            .register(capabilities::EXTENSIONS_PROGRAMS, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::PROGRAM_UPDATE_REVIEW,
            capabilities::EXTENSIONS_PROGRAMS,
            Permission::Read,
            program_update_review,
        )?,
        methods.register(
            Owner::Core,
            extensions::PROGRAM_UPDATE,
            capabilities::EXTENSIONS_PROGRAMS,
            Permission::HostAdmin,
            program_update,
        )?,
        // Its own capability: checks installed vs. latest versions of host CLIs (decision 0265).
        registries
            .capabilities
            .register(capabilities::EXTENSIONS_PROGRAM_UPDATES, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::PROGRAM_UPDATES_CHECK,
            capabilities::EXTENSIONS_PROGRAM_UPDATES,
            Permission::Read,
            program_updates_check,
        )?,
        // Its own capability: a reinstall runs vendor commands, so only the run needs administration.
        registries
            .capabilities
            .register(capabilities::EXTENSIONS_REINSTALL, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::PROGRAM_REINSTALL_REVIEW,
            capabilities::EXTENSIONS_REINSTALL,
            Permission::Read,
            program_reinstall_review,
        )?,
        methods.register(
            Owner::Core,
            extensions::PROGRAM_REINSTALL,
            capabilities::EXTENSIONS_REINSTALL,
            Permission::HostAdmin,
            program_reinstall,
        )?,
        methods.register(
            Owner::Core,
            extensions::SET_ENABLED,
            cap,
            Permission::HostAdmin,
            set_enabled,
        )?,
        methods.register(
            Owner::Core,
            extensions::REMOVE,
            cap,
            Permission::HostAdmin,
            remove,
        )?,
        registries
            .capabilities
            .register(capabilities::EXTENSION_SETTINGS, Owner::Core)?,
        methods.register(
            Owner::Core,
            extensions::SETTINGS_GET,
            capabilities::EXTENSION_SETTINGS,
            Permission::Read,
            settings_get,
        )?,
        methods.register(
            Owner::Core,
            extensions::SETTINGS_SET,
            capabilities::EXTENSION_SETTINGS,
            Permission::HostAdmin,
            settings_set,
        )?,
        methods.register(
            Owner::Core,
            extensions::GIT_INSPECT,
            cap,
            Permission::HostAdmin,
            git_inspect,
        )?,
        methods.register(
            Owner::Core,
            extensions::GIT_INSTALL_EXTENSION,
            cap,
            Permission::HostAdmin,
            git_install_extension,
        )?,
        methods.register(
            Owner::Core,
            extensions::GIT_INSTALL_SKILLS,
            cap,
            Permission::HostAdmin,
            git_install_skills,
        )?,
        methods.register(
            Owner::Core,
            extensions::GIT_CANCEL,
            cap,
            Permission::HostAdmin,
            git_cancel,
        )?,
    ])
}

async fn list(ctx: RequestCtx, _params: NoParams) -> Result<ExtensionList, ErrorBody> {
    let mut items = on_extensions(&ctx, |extensions| extensions.list()).await?;
    apply_project_plugin_overrides(&ctx, &mut items).await;
    hide_host_paths(&ctx, &mut items);
    Ok(ExtensionList {
        extensions: wire_all(&items)?,
    })
}

async fn catalogue(ctx: RequestCtx, _params: NoParams) -> Result<ExtensionList, ErrorBody> {
    let mut items = on_extensions(&ctx, |extensions| extensions.catalogue()).await?;
    apply_project_plugin_overrides(&ctx, &mut items).await;
    hide_host_paths(&ctx, &mut items);
    Ok(ExtensionList {
        extensions: wire_all(&items)?,
    })
}

async fn get(ctx: RequestCtx, params: ExtensionRef) -> Result<ExtensionItem, ErrorBody> {
    let mut item = on_extensions(&ctx, move |extensions| extensions.get(&params.id)).await?;
    apply_project_plugin_overrides(&ctx, std::slice::from_mut(&mut item)).await;
    hide_item_path(&ctx, &mut item);
    wire(&item)
}

async fn apply_project_plugin_overrides(ctx: &RequestCtx, items: &mut [Item]) {
    let Principal::Run(run) = &ctx.principal else {
        return;
    };
    let project_id = run.project.clone();
    let Ok(overrides) = store_blocking::run(&ctx.state, move |store| {
        store.list_project_component_overrides(&project_id)
    })
    .await
    else {
        return;
    };
    for item in items {
        if item.state == ItemState::Enabled
            && overrides.iter().any(|ov| {
                ov.kind == ProjectComponentKind::Plugin && !ov.enabled && ov.component_id == item.id
            })
        {
            item.state = ItemState::Disabled;
        }
    }
}

async fn inspect(
    ctx: RequestCtx,
    params: ExtensionInspectParams,
) -> Result<ExtensionReview, ErrorBody> {
    let source = Source::parse(&params.source).map_err(error_body)?;
    authorize(&ctx.principal, inspect_permission(&source))?;
    let review = on_extensions(&ctx, move |extensions| extensions.inspect(&source)).await?;
    let mut review: ExtensionReview = wire(&review)?;
    if !may_see_host_paths(&ctx) {
        for plan in &mut review.cli {
            if let CliPlanState::Detected { path } = &mut plan.state {
                *path = None;
            }
        }
    }
    Ok(review)
}

/// The catalogue is built in, so `Read` reviews it. A `dir:` or `file:` source reads a host path, which only a host
/// administrator may probe.
fn inspect_permission(source: &Source) -> Permission {
    match source {
        Source::Catalogue(_) => Permission::Read,
        Source::Dir(_) | Source::File(_) => Permission::HostAdmin,
    }
}

async fn asset(ctx: RequestCtx, params: ExtensionAssetParams) -> Result<ExtensionAsset, ErrorBody> {
    let bytes = {
        let (id, path) = (params.id.clone(), params.path.clone());
        on_extensions(&ctx, move |extensions| extensions.asset(&id, &path)).await?
    };
    Ok(ExtensionAsset {
        id: params.id,
        path: params.path,
        size: bytes.len() as u64,
        data: STANDARD.encode(bytes),
    })
}

async fn install(
    ctx: RequestCtx,
    params: ExtensionInstallParams,
) -> Result<ExtensionInstalled, ErrorBody> {
    if params.run_installer {
        refuse_agent_run(
            params.agent_token.as_deref(),
            "an agent cannot run a vendor installer; ask the person to run the command",
        )?;
    }
    let entry = changing_extensions(&ctx, move |extensions| {
        extensions.install(
            &Source::parse(&params.source)?,
            params.consent.as_deref(),
            params.run_installer,
            params.sha256.as_deref(),
        )
    })
    .await?;
    ctx.state.program_updates.invalidate();
    publish(&ctx, TOPIC_EXTENSION_INSTALLED, &entry.id);
    wire(&entry)
}

/// Brings an installed package up to date in place. It publishes `extension.installed`, so readers reload the package.
async fn update(
    ctx: RequestCtx,
    params: ExtensionUpdateParams,
) -> Result<ExtensionInstalled, ErrorBody> {
    refuse_agent_run(
        params.agent_token.as_deref(),
        "an agent cannot update an extension; ask the person to run the command",
    )?;
    let entry = changing_extensions(&ctx, move |extensions| {
        extensions.update(
            &params.id,
            params.consent.as_deref(),
            params.sha256.as_deref(),
        )
    })
    .await?;
    ctx.state.program_updates.invalidate();
    publish(&ctx, TOPIC_EXTENSION_INSTALLED, &entry.id);
    wire(&entry)
}

/// The runs of a package, oldest first. Their output is hidden from a caller without host administration.
async fn log(ctx: RequestCtx, params: ExtensionRef) -> Result<ExtensionLog, ErrorBody> {
    let id = params.id.clone();
    let records = on_extensions(&ctx, move |extensions| extensions.runs(&params.id)).await?;
    let mut runs = wire_all(&records)?;
    hide_run_output(&mut runs, may_see_host_paths(&ctx));
    Ok(ExtensionLog { id, runs })
}

/// A run's output names the service host's commands and files, so only a host administrator gets it.
fn hide_run_output(runs: &mut [ExtensionRun], may_see_output: bool) {
    if !may_see_output {
        for run in runs {
            run.output.clear();
        }
    }
}

/// Restores the version an update replaced. It publishes `extension.installed`, so readers reload the package.
async fn rollback(
    ctx: RequestCtx,
    params: ExtensionRollbackParams,
) -> Result<ExtensionInstalled, ErrorBody> {
    refuse_agent_run(
        params.agent_token.as_deref(),
        "an agent cannot roll back an extension; ask the person to run the command",
    )?;
    let entry = changing_extensions(&ctx, move |extensions| {
        extensions.rollback(&params.id, params.consent.as_deref())
    })
    .await?;
    ctx.state.program_updates.invalidate();
    publish(&ctx, TOPIC_EXTENSION_INSTALLED, &entry.id);
    wire(&entry)
}

async fn program_updates_check(
    ctx: RequestCtx,
    params: ProgramUpdatesCheckParams,
) -> Result<ProgramUpdatesCheckResult, ErrorBody> {
    let may_see_paths = may_see_host_paths(&ctx);
    ctx.state
        .program_updates
        .check(Arc::clone(&ctx.state.extensions), params)
        .await
        .map_err(|error| refusal_body(error, may_see_paths))
}

async fn program_update_review(
    ctx: RequestCtx,
    params: ProgramUpdateParams,
) -> Result<ProgramUpdateReview, ErrorBody> {
    let review = on_extensions(&ctx, move |extensions| {
        extensions.review_program_update(&params.id, &params.program)
    })
    .await?;
    wire(&review)
}

async fn program_update(
    ctx: RequestCtx,
    params: ProgramUpdateParams,
) -> Result<ProgramUpdated, ErrorBody> {
    refuse_agent_run(
        params.agent_token.as_deref(),
        "an agent cannot update a program; ask the person to run the command",
    )?;
    let updated = on_extensions(&ctx, move |extensions| {
        extensions.update_program(&params.id, &params.program, params.consent.as_deref())
    })
    .await?;
    ctx.state.program_updates.invalidate();
    wire(&updated)
}

async fn program_reinstall_review(
    ctx: RequestCtx,
    params: ProgramReinstallParams,
) -> Result<ProgramReinstallReview, ErrorBody> {
    let review = on_extensions(&ctx, move |extensions| {
        extensions.review_program_reinstall(&params.id, &params.program)
    })
    .await?;
    wire(&review)
}

async fn program_reinstall(
    ctx: RequestCtx,
    params: ProgramReinstallParams,
) -> Result<ProgramReinstalled, ErrorBody> {
    refuse_agent_run(
        params.agent_token.as_deref(),
        "an agent cannot reinstall a program; ask the person to run the command",
    )?;
    let reinstalled = on_extensions(&ctx, move |extensions| {
        extensions.reinstall_program(&params.id, &params.program, params.consent.as_deref())
    })
    .await?;
    ctx.state.program_updates.invalidate();
    wire(&reinstalled)
}

async fn set_enabled(
    ctx: RequestCtx,
    params: ExtensionSetEnabledParams,
) -> Result<ExtensionEnabled, ErrorBody> {
    let outcome = changing_extensions(&ctx, move |extensions| {
        extensions.set_enabled(&params.id, params.enabled)
    })
    .await?;
    if outcome.changed {
        let topic = if outcome.enabled {
            TOPIC_EXTENSION_ENABLED
        } else {
            TOPIC_EXTENSION_DISABLED
        };
        publish(&ctx, topic, &outcome.id);
    }
    wire(&outcome)
}

async fn remove(
    ctx: RequestCtx,
    params: ExtensionRemoveParams,
) -> Result<ExtensionRemoved, ErrorBody> {
    if params.uninstall_cli {
        refuse_agent_run(
            params.agent_token.as_deref(),
            "an agent cannot run a vendor uninstaller; ask the person to run the command",
        )?;
    }
    let removed = changing_extensions(&ctx, move |extensions| {
        extensions.remove(
            &params.id,
            params.delete_agent_homes,
            params.uninstall_cli,
            params.uninstall_consent.as_deref(),
        )
    })
    .await?;
    let store = ctx.state.store.clone();
    let id = removed.id.clone();
    let may_see_paths = may_see_host_paths(&ctx);
    ctx.state
        .activity
        .blocking(move || clear_package_settings(&store, &id))
        .await
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the extension settings cleanup task failed: {error}"),
            )
        })?
        .map_err(|error| refusal_body(error, may_see_paths))?;
    ctx.state.program_updates.invalidate();
    publish(&ctx, TOPIC_EXTENSION_REMOVED, &removed.id);
    wire(&removed)
}

async fn settings_get(
    ctx: RequestCtx,
    params: ExtensionRef,
) -> Result<ExtensionSettings, ErrorBody> {
    let extensions = Arc::clone(&ctx.state.extensions);
    let store = ctx.state.store.clone();
    let may_see_paths = may_see_host_paths(&ctx);
    let settings = ctx
        .state
        .activity
        .blocking(move || get_package_settings(&extensions, &store, &params.id))
        .await
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the extensions task failed: {error}"),
            )
        })?
        .map_err(|error| refusal_body(error, may_see_paths))?;
    wire(&settings)
}

async fn settings_set(
    ctx: RequestCtx,
    params: ExtensionSettingsSetParams,
) -> Result<ExtensionSettingValue, ErrorBody> {
    let extensions = Arc::clone(&ctx.state.extensions);
    let store = ctx.state.store.clone();
    let may_see_paths = may_see_host_paths(&ctx);
    let id = params.id.clone();
    let key = params.key.clone();
    let value = params.value;
    let updated = ctx
        .state
        .activity
        .blocking(move || set_package_setting(&extensions, &store, &id, &key, value))
        .await
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the extensions task failed: {error}"),
            )
        })?
        .map_err(|error| refusal_body(error, may_see_paths))?;
    publish(
        &ctx,
        TOPIC_CONFIG_CHANGED,
        &format!("ext:{}/{}", params.id, updated.key),
    );
    wire(&updated)
}

async fn git_inspect(
    ctx: RequestCtx,
    params: GitInspectParams,
) -> Result<GitInspectResult, ErrorBody> {
    let url = params.url;
    let outcome = on_extensions(&ctx, move |extensions| {
        git_source::clone_and_inspect(extensions, &url)
    })
    .await?;

    match outcome {
        GitInspectOutcome::Extension {
            staging,
            url,
            repo_dir,
            review,
        } => {
            let review: ExtensionReview = wire(&review)?;
            let staging_id = insert_git_staging(StagedGitCheckout::Extension {
                staging,
                url: url.clone(),
                repo_dir,
                created_at: Instant::now(),
            });
            Ok(GitInspectResult::Extension {
                staging_id,
                url,
                review: Box::new(review),
            })
        }
        GitInspectOutcome::Skills {
            staging,
            url,
            skills,
        } => {
            let detected_agents = match discovery_request(&ctx, Vec::new()).await {
                Ok(request) => match ctx.state.skills.scan(request, false).await {
                    Ok(scan) => core_skills::detected_agents(&scan.sources)
                        .into_iter()
                        .map(wire_agent)
                        .collect(),
                    Err(_) => Vec::new(),
                },
                Err(_) => Vec::new(),
            };
            let candidates = skills
                .iter()
                .map(|skill| GitSkillCandidate {
                    id: skill.id.clone(),
                    slug: skill.slug.clone(),
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    relative_path: skill.relative_path.clone(),
                })
                .collect();
            let staging_id = insert_git_staging(StagedGitCheckout::Skills {
                staging,
                url: url.clone(),
                skills,
                created_at: Instant::now(),
            });
            Ok(GitInspectResult::Skills {
                staging_id,
                url,
                skills: candidates,
                detected_agents,
            })
        }
    }
}

async fn git_install_extension(
    ctx: RequestCtx,
    params: GitInstallExtensionParams,
) -> Result<ExtensionInstalled, ErrorBody> {
    if params.run_installer {
        refuse_agent_run(
            params.agent_token.as_deref(),
            "an agent cannot run a vendor installer; ask the person to run the command",
        )?;
    }
    let Some(entry) = take_git_staging(&params.staging_id) else {
        return Err(ErrorBody::new(
            codes::EXTENSION_NOT_FOUND,
            "the staged repository expired or was already closed; clone it again",
        ));
    };
    let StagedGitCheckout::Extension {
        staging,
        url,
        repo_dir,
        created_at,
    } = entry
    else {
        return Err(ErrorBody::new(
            codes::EXTENSION_INVALID_SOURCE,
            "the staged repository contains skills, not an extension.json package",
        ));
    };

    let staging_id = params.staging_id.clone();
    let repo_for_install = repo_dir.clone();
    let url_for_install = url.clone();
    let extensions = Arc::clone(&ctx.state.extensions);
    let points = Arc::clone(&ctx.state.extension_points);
    let may_see_paths = may_see_host_paths(&ctx);
    let consent = params.consent.clone();
    let run_installer = params.run_installer;

    let result = ctx
        .state
        .activity
        .blocking(move || {
            let outcome = extensions.install_staged_dir(
                &repo_for_install,
                &url_for_install,
                consent.as_deref(),
                run_installer,
            );
            sync_extension_points(&points, &extensions);
            outcome
        })
        .await
        .map_err(|error| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("the extensions task failed: {error}"),
            )
        })?;

    let installed = match result {
        Ok(entry) => {
            drop(staging);
            entry
        }
        Err(
            err @ (Error::ConsentRequired
            | Error::ConsentMismatch
            | Error::InstallerConsentRequired),
        ) => {
            restore_git_staging(
                staging_id,
                StagedGitCheckout::Extension {
                    staging,
                    url,
                    repo_dir,
                    created_at,
                },
            );
            return Err(refusal_body(err, may_see_paths));
        }
        Err(err) => {
            drop(staging);
            return Err(refusal_body(err, may_see_paths));
        }
    };

    ctx.state.program_updates.invalidate();
    publish(&ctx, TOPIC_EXTENSION_INSTALLED, &installed.id);
    wire(&installed)
}

async fn git_install_skills(
    ctx: RequestCtx,
    params: GitInstallSkillsParams,
) -> Result<GitInstallSkillsResult, ErrorBody> {
    if params.skill_ids.is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "select at least one skill to install",
        ));
    }
    let agents = core_agents(&params.agents)?;
    let (root, scope) = git_skill_scope(&ctx, &params.target).await?;

    let Some(entry) = take_git_staging(&params.staging_id) else {
        return Err(ErrorBody::new(
            codes::EXTENSION_NOT_FOUND,
            "the staged repository expired or was already closed; clone it again",
        ));
    };
    let StagedGitCheckout::Skills {
        staging,
        url,
        skills,
        created_at,
    } = entry
    else {
        return Err(ErrorBody::new(
            codes::EXTENSION_INVALID_SOURCE,
            "the staged repository contains an extension package, not standalone skills",
        ));
    };

    let selected: Vec<DiscoveredGitSkill> = params
        .skill_ids
        .iter()
        .filter_map(|id| skills.iter().find(|s| &s.id == id).cloned())
        .collect();
    if selected.len() != params.skill_ids.len() {
        restore_git_staging(
            params.staging_id,
            StagedGitCheckout::Skills {
                staging,
                url,
                skills,
                created_at,
            },
        );
        return Err(ErrorBody::new(
            codes::SKILL_NOT_FOUND,
            "one or more selected skills were not found in the staged repository",
        ));
    }

    let store = record(&ctx);
    let lock = Arc::clone(&ctx.state.skills.placements);
    let mut placed = Vec::with_capacity(selected.len());
    for skill in selected {
        let root = root.clone();
        let scope = scope.clone();
        let store = store.clone();
        let agents = agents.clone();
        let lock = Arc::clone(&lock);
        let skill_dir = skill.skill_dir.clone();
        let report = run_placement(move || {
            let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
            core_skills::place_skill_in(&root, &scope, &store, &skill_dir, &agents)
        })
        .await?;
        placed.push(report_to_wire(&report, true));
    }

    drop(staging);
    ctx.state.skills.invalidate();
    Ok(GitInstallSkillsResult { url, placed })
}

async fn git_skill_scope(
    ctx: &RequestCtx,
    target: &PlacementTarget,
) -> Result<(PathBuf, core_skills::PlacementScope), ErrorBody> {
    match (target.scope, target.workspace_id.as_deref()) {
        (PlacementScope::Global, None) => Ok((
            ctx.state.skills.home()?,
            core_skills::PlacementScope::Global,
        )),
        (PlacementScope::Global, Some(_)) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "a global placement names no workspace",
        )),
        (PlacementScope::Workspace, Some(id)) if !id.is_empty() => {
            let domain = shared(ctx);
            let selector = id.to_owned();
            let workspace = blocking(move || domain.show_workspace(&selector)).await?;
            if workspace.id != id || workspace.state == WorkspaceState::Removing {
                return Err(ErrorBody::new(
                    codes::WORKSPACE_NOT_FOUND,
                    "no workspace with that id is found on this host",
                ));
            }
            if workspace.missing {
                return Err(ErrorBody::new(
                    codes::PATH_NOT_FOUND,
                    "the folder of that workspace is missing",
                ));
            }
            Ok((
                PathBuf::from(workspace.path),
                core_skills::PlacementScope::Workspace(id.to_owned()),
            ))
        }
        (PlacementScope::Workspace, _) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "a workspace placement names its workspace_id",
        )),
        (PlacementScope::Unknown, _) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "`scope` names a scope this build does not know",
        )),
    }
}

async fn git_cancel(
    _ctx: RequestCtx,
    params: GitCancelParams,
) -> Result<GitCancelResult, ErrorBody> {
    let removed = take_git_staging(&params.staging_id).is_some();
    Ok(GitCancelResult { removed })
}

/// Whether the caller may see host paths: only a host administrator, since a path names the service host's files.
fn may_see_host_paths(ctx: &RequestCtx) -> bool {
    authorize(&ctx.principal, Permission::HostAdmin).is_ok()
}

/// Host paths of detected programs reach a host administrator only; anyone else sees that the program is detected.
fn hide_host_paths(ctx: &RequestCtx, items: &mut [Item]) {
    if !may_see_host_paths(ctx) {
        for item in items {
            strip_program_paths(item);
        }
    }
}

fn hide_item_path(ctx: &RequestCtx, item: &mut Item) {
    if !may_see_host_paths(ctx) {
        strip_program_paths(item);
    }
}

fn strip_program_paths(item: &mut Item) {
    for agent in item.agents.iter_mut().chain(&mut item.programs) {
        agent.program_path = None;
    }
}

/// Refuses a vendor installer or uninstaller that a request from an agent run asks for: a person must run it (0062,
/// second review). A request carries the run's token when an agent sent it.
fn refuse_agent_run(agent_token: Option<&str>, message: &str) -> Result<(), ErrorBody> {
    if agent_token.is_some_and(|token| !token.is_empty()) {
        return Err(ErrorBody::new(codes::EXTENSION_NEEDS_PERSON, message));
    }
    Ok(())
}

/// Runs one blocking call of the extension service and maps its refusal to the protocol error.
async fn on_extensions<T, F>(ctx: &RequestCtx, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Extensions) -> Result<T, Error> + Send + 'static,
{
    let extensions = Arc::clone(&ctx.state.extensions);
    let may_see_paths = may_see_host_paths(ctx);
    // Counted until it returns, so the profile lock outlives an install and the next start's sweep never sees it.
    match ctx.state.activity.blocking(move || call(&extensions)).await {
        Ok(result) => result.map_err(|error| refusal_body(error, may_see_paths)),
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the extensions task failed: {error}"),
        )),
    }
}

/// [`on_extensions`] for a call that can change which packages are enabled: the extension points follow, whether the
/// call succeeded or not (decision 0153).
async fn changing_extensions<T, F>(ctx: &RequestCtx, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Extensions) -> Result<T, Error> + Send + 'static,
{
    let points = Arc::clone(&ctx.state.extension_points);
    on_extensions(ctx, move |extensions| {
        let result = call(extensions);
        sync_extension_points(&points, extensions);
        result
    })
    .await
}

/// The protocol error of a refusal: its own code, which for a guard is the guard's (`agent.busy`).
fn error_body(error: Error) -> ErrorBody {
    refusal_body(error, false)
}

/// The protocol error of a refusal. A failed vendor command also says what it looked for; the folders it searched and
/// its last output name host paths, so only a host administrator gets those (decision 0092).
fn refusal_body(error: Error, may_see_host_paths: bool) -> ErrorBody {
    let mut message = error.to_string();
    let mut data = error.data();
    if let Some(diagnosis) = error.diagnosis() {
        message.push_str(&failure_detail(diagnosis, may_see_host_paths));
    }
    if !may_see_host_paths && let Some(serde_json::Value::Object(fields)) = &mut data {
        fields.remove("searched");
        fields.remove("output_tail");
    }
    let mut body = ErrorBody::new(error.code(), message);
    body.data = data;
    body
}

/// The lines a failed vendor command adds to its message, one per fact, each on its own line.
fn failure_detail(diagnosis: &Diagnosis, may_see_host_paths: bool) -> String {
    let mut lines = Vec::new();
    if !diagnosis.programs.is_empty() {
        let source = if diagnosis.search.source.is_empty() {
            String::new()
        } else {
            format!(" on the {} PATH", diagnosis.search.source)
        };
        lines.push(format!(
            "Looked for {}{source}.",
            diagnosis.programs.join(", ")
        ));
    }
    if may_see_host_paths {
        if !diagnosis.search.dirs.is_empty() {
            lines.push(format!("Searched: {}", diagnosis.search.dirs.join("; ")));
        }
        if !diagnosis.output_tail.is_empty() {
            lines.push("Last output:".to_owned());
            lines.extend(diagnosis.output_tail.iter().cloned());
        }
    }
    lines.iter().map(|line| format!("\n{line}")).collect()
}

/// A service view in its wire shape.
fn wire<T: Serialize, R: DeserializeOwned>(view: &T) -> Result<R, ErrorBody> {
    serde_json::to_value(view)
        .and_then(serde_json::from_value)
        .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))
}

fn wire_all<T: Serialize, R: DeserializeOwned>(views: &[T]) -> Result<Vec<R>, ErrorBody> {
    views.iter().map(wire).collect()
}

#[cfg(test)]
mod failure_tests {
    use massorca_core_extensions::Diagnosis;
    use massorca_core_extensions::host::ProgramSearch;

    use super::*;

    fn failed_install() -> Error {
        Error::InstallerFailed {
            agent: "codex".to_owned(),
            message: "`npm` was not found on PATH".to_owned(),
            diagnosis: Box::new(Diagnosis {
                programs: vec!["npm".to_owned()],
                search: ProgramSearch {
                    source: "registry".to_owned(),
                    dirs: vec!["C:\\Tools".to_owned()],
                },
                output_tail: vec!["could not start".to_owned()],
            }),
        }
    }

    /// A caller without host administration learns what was looked for, not the host's folders or its output.
    #[test]
    fn a_caller_without_host_administration_gets_no_host_paths_or_output() {
        let body = refusal_body(failed_install(), false);
        assert!(
            body.message
                .contains("Looked for npm on the registry PATH."),
            "{}",
            body.message
        );
        assert!(
            !body.message.contains("C:\\Tools") && !body.message.contains("could not start"),
            "{}",
            body.message
        );
        let data = body.data.expect("the data says what was looked for");
        assert_eq!(data["programs"], serde_json::json!(["npm"]));
        assert!(data.get("searched").is_none(), "{data}");
        assert!(data.get("output_tail").is_none(), "{data}");
    }

    /// A host administrator also gets the folders searched and the last output of the command.
    #[test]
    fn a_host_administrator_gets_the_folders_searched_and_the_last_output() {
        let body = refusal_body(failed_install(), true);
        assert!(
            body.message.contains("Searched: C:\\Tools"),
            "{}",
            body.message
        );
        assert!(body.message.contains("could not start"), "{}", body.message);
        let data = body.data.expect("the data");
        assert_eq!(data["searched"], serde_json::json!(["C:\\Tools"]));
    }

    /// A verify that fails after the vendor command ran: a caller without host administration learns the command that
    /// ran, not the folders searched or the output.
    #[test]
    fn a_failed_verify_without_host_administration_keeps_the_command_and_drops_the_paths() {
        let failed_verify = Error::VerifyFailed {
            agent: "codex".to_owned(),
            message: "`codex` does not resolve".to_owned(),
            installer: Some(vec![
                "npm".to_owned(),
                "install".to_owned(),
                "-g".to_owned(),
                "codex".to_owned(),
            ]),
            diagnosis: Box::new(Diagnosis {
                programs: vec!["codex".to_owned()],
                search: ProgramSearch {
                    source: "registry".to_owned(),
                    dirs: vec!["C:\\Tools".to_owned()],
                },
                output_tail: vec!["added 1 package".to_owned()],
            }),
        };

        let body = refusal_body(failed_verify, false);

        assert!(
            !body.message.contains("C:\\Tools") && !body.message.contains("added 1 package"),
            "{}",
            body.message
        );
        let data = body.data.expect("the data says what ran");
        assert_eq!(
            data["command"],
            serde_json::json!(["npm", "install", "-g", "codex"])
        );
        assert!(data.get("searched").is_none(), "{data}");
        assert!(data.get("output_tail").is_none(), "{data}");
    }
}

#[cfg(test)]
mod tests {
    use massorca_core_extensions::codes as core_codes;
    use massorca_ext_package::codes as package_codes;

    use super::*;

    /// The protocol owns the code strings; the crates that raise them must spell them the same.
    #[test]
    fn the_protocol_codes_match_the_codes_the_crates_raise() {
        let pairs = [
            (core_codes::INVALID_SOURCE, codes::EXTENSION_INVALID_SOURCE),
            (
                core_codes::NO_PREVIOUS_VERSION,
                codes::EXTENSION_NO_PREVIOUS_VERSION,
            ),
            (core_codes::NOT_FOUND, codes::EXTENSION_NOT_FOUND),
            (core_codes::NOT_INSTALLED, codes::EXTENSION_NOT_INSTALLED),
            (
                core_codes::ALREADY_INSTALLED,
                codes::EXTENSION_ALREADY_INSTALLED,
            ),
            (core_codes::KIND_CONFLICT, codes::EXTENSION_KIND_CONFLICT),
            (core_codes::HASH_REQUIRED, codes::EXTENSION_HASH_REQUIRED),
            (
                core_codes::CONSENT_REQUIRED,
                codes::EXTENSION_CONSENT_REQUIRED,
            ),
            (
                core_codes::CONSENT_MISMATCH,
                codes::EXTENSION_CONSENT_MISMATCH,
            ),
            (
                core_codes::INSTALLER_CONSENT_REQUIRED,
                codes::EXTENSION_INSTALLER_CONSENT_REQUIRED,
            ),
            (
                core_codes::INSTALLER_FAILED,
                codes::EXTENSION_INSTALLER_FAILED,
            ),
            (core_codes::VERIFY_FAILED, codes::EXTENSION_VERIFY_FAILED),
            (
                core_codes::ASSET_NOT_LISTED,
                codes::EXTENSION_ASSET_NOT_LISTED,
            ),
            (
                core_codes::ASSET_TOO_LARGE,
                codes::EXTENSION_ASSET_TOO_LARGE,
            ),
            (
                core_codes::INVALID_LOCKFILE,
                codes::EXTENSION_INVALID_LOCKFILE,
            ),
            (core_codes::IO, codes::EXTENSION_IO),
            (core_codes::TAMPERED, codes::EXTENSION_TAMPERED),
            (
                core_codes::SETTING_UNKNOWN,
                codes::EXTENSION_SETTING_UNKNOWN,
            ),
            (
                core_codes::SETTING_INVALID,
                codes::EXTENSION_SETTING_INVALID,
            ),
            (core_codes::BUSY, codes::EXTENSION_BUSY),
            (
                core_codes::VENDOR_COMMAND_REFUSED,
                codes::EXTENSION_VENDOR_COMMAND_REFUSED,
            ),
            (
                core_codes::RESERVED_PUBLISHER,
                codes::EXTENSION_RESERVED_PUBLISHER,
            ),
            (
                package_codes::INVALID_MANIFEST,
                codes::EXTENSION_INVALID_MANIFEST,
            ),
            (package_codes::INVALID_HASH, codes::EXTENSION_INVALID_HASH),
            (package_codes::HASH_MISMATCH, codes::EXTENSION_HASH_MISMATCH),
            (
                package_codes::INVALID_ARCHIVE,
                codes::EXTENSION_INVALID_ARCHIVE,
            ),
            (package_codes::UNSAFE_PATH, codes::EXTENSION_UNSAFE_PATH),
            (package_codes::UNSAFE_ENTRY, codes::EXTENSION_UNSAFE_ENTRY),
            (
                package_codes::LIMIT_EXCEEDED,
                codes::EXTENSION_LIMIT_EXCEEDED,
            ),
            (package_codes::MISSING_FILE, codes::EXTENSION_MISSING_FILE),
        ];
        for (raised, owned) in pairs {
            assert_eq!(raised, owned);
            assert!(owned.starts_with(codes::EXTENSION_PREFIX));
        }
    }

    #[test]
    fn a_refusal_keeps_the_code_of_the_feature_that_refused() {
        let refused = Error::Refused {
            owner: "agents".to_owned(),
            error: massorca_core_extensions::HookError::new(codes::AGENT_BUSY, "a session is live"),
        };

        let body = error_body(refused);

        assert_eq!(body.code, codes::AGENT_BUSY);
        assert!(body.message.contains("a session is live"));
    }
}

#[cfg(test)]
mod run_log_tests {
    use massorca_protocol::methods::extensions::{
        ExtensionRun, ExtensionRunAction, ExtensionRunOutcome,
    };

    use super::hide_run_output;

    fn failed_install() -> ExtensionRun {
        ExtensionRun {
            at_ms: 1,
            action: ExtensionRunAction::Install,
            from_version: None,
            to_version: Some("1.2.0".to_owned()),
            outcome: ExtensionRunOutcome::Failed,
            output: vec!["ran npm install -> 3".to_owned()],
        }
    }

    /// Output lines name the service host's commands, so a caller without host administration sees the runs without them.
    #[test]
    fn a_caller_without_host_administration_gets_the_runs_without_output() {
        let mut runs = vec![failed_install()];
        hide_run_output(&mut runs, false);
        assert!(runs[0].output.is_empty());
        assert_eq!(runs[0].outcome, ExtensionRunOutcome::Failed);
        assert_eq!(runs[0].to_version.as_deref(), Some("1.2.0"));
    }

    #[test]
    fn a_host_administrator_gets_the_output_of_each_run() {
        let mut runs = vec![failed_install()];
        hide_run_output(&mut runs, true);
        assert_eq!(runs[0].output, ["ran npm install -> 3"]);
    }
}
