//! `massorca project add|clone|list|show|inspect|rm|set-base|update|init-git|trust-scripts|github-account|github-repos`: registering, cloning, unregistering, inspecting and setting the base of projects, initialising git in folder projects, trusting their `massorca.yaml` scripts, and choosing the GitHub CLI account a project uses (decision 0262), through the service.

use massorca_protocol::methods::hosted_services::{GhRepoList, GhReposParams};
use massorca_protocol::methods::projects::{
    self, GithubAccountRef, Project, ProjectAddParams, ProjectCloneParams, ProjectGithubAccount,
    ProjectGithubAccountSetParams, ProjectInspectParams, ProjectInspection, ProjectKind,
    ProjectRef, ProjectRemoveParams, ProjectScript, ProjectScripts, ProjectScriptsParams,
    ProjectSetBaseParams, ProjectTrustScriptParams, ProjectUpdateParams,
};
use massorca_protocol::methods::workspaces::WorkspaceListParams;
use massorca_protocol::{capabilities, codes};

use std::path::PathBuf;

use crate::args::{ProjectAddArgs, ProjectCloneArgs, ProjectCommand, ProjectGithubAccountCommand};
use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::project_icon;
use crate::target::Target;
use crate::workspace_text;

/// Runs one `project` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: ProjectCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let paths = PathRules::for_target(target);
    match command {
        ProjectCommand::Add(args) => {
            let params = add_params(args, paths)?;
            let project = client.project_add(&params).await?;
            if params.kind.is_none() && project.kind == ProjectKind::Folder {
                output.progress(&workspace_text::plain_folder_warning(&project.path));
            }
            let mut lines = vec![workspace_text::project_line(&project, "added")];
            if project.icon.is_some() {
                lines.push(workspace_text::project_icon_line(&project));
            }
            output.success(&project, &lines);
        }
        ProjectCommand::Clone(args) => {
            let params = clone_params(args, paths)?;
            output.progress(&format!("cloning into {}", params.path));
            let project = client.project_clone(&params).await?;
            let mut lines = vec![workspace_text::project_line(&project, "cloned")];
            if project.icon.is_some() {
                lines.push(workspace_text::project_icon_line(&project));
            }
            output.success(&project, &lines);
        }
        ProjectCommand::GithubAccount { command } => {
            let shown = match command {
                ProjectGithubAccountCommand::Show { project } => {
                    let project = paths.selector(&project)?;
                    client
                        .project_github_account_get(&ProjectRef { project })
                        .await?
                }
                ProjectGithubAccountCommand::Set { project, account } => {
                    let params = ProjectGithubAccountSetParams {
                        project: paths.selector(&project)?,
                        account: Some(parse_account(&account)?),
                    };
                    client.project_github_account_set(&params).await?
                }
                ProjectGithubAccountCommand::Clear { project } => {
                    let params = ProjectGithubAccountSetParams {
                        project: paths.selector(&project)?,
                        account: None,
                    };
                    client.project_github_account_set(&params).await?
                }
            };
            output.success(&shown, &[account_line(&shown)]);
        }
        ProjectCommand::GithubRepos {
            account,
            query,
            limit,
            page,
        } => {
            let account = parse_account(&account)?;
            let params = GhReposParams {
                host: account.host,
                login: account.login,
                query,
                limit,
                page,
            };
            let list = client.gh_repos(&params).await?;
            output.success(&list, &repo_lines(&list));
        }
        ProjectCommand::List => {
            let list = client.project_list().await?;
            let lines = if list.projects.is_empty() {
                vec!["no projects".to_owned()]
            } else {
                workspace_text::project_table(&list.projects)
            };
            output.success(&list, &lines);
        }
        ProjectCommand::Show { project } => {
            let project = paths.selector(&project)?;
            let shown = client.project_show(&ProjectRef { project }).await?;
            output.success(&shown, &workspace_text::project_details(&shown));
        }
        ProjectCommand::Inspect { path } => {
            let params = ProjectInspectParams {
                path: paths.path(&path)?,
            };
            let inspection: ProjectInspection = client.call(projects::INSPECT, &params).await?;
            output.success(&inspection, &workspace_text::inspection_lines(&inspection));
        }
        ProjectCommand::Rm {
            project,
            forget_workspaces,
        } => {
            let project = paths.selector(&project)?;
            let forgotten = if forget_workspaces {
                // The service forgets archived workspaces too, so count them when the host has them.
                let include_archived = client
                    .welcome()
                    .capabilities
                    .iter()
                    .any(|name| name == capabilities::WORKSPACE_ARCHIVE);
                let list = WorkspaceListParams {
                    project: Some(project.clone()),
                    include_archived,
                    parent: None,
                };
                Some(client.workspace_list(&list).await?.workspaces.len())
            } else {
                None
            };
            let params = ProjectRemoveParams {
                project,
                forget_workspaces,
            };
            let removed: Project = client.call(projects::REMOVE, &params).await?;
            let mut lines = vec![workspace_text::project_line(&removed, "removed")];
            if let Some(count) = forgotten {
                lines.push(workspace_text::forgotten_line(count));
            }
            output.success(&removed, &lines);
        }
        ProjectCommand::SetBase {
            project,
            base,
            clear,
        } => {
            let project = paths.selector(&project)?;
            let base = if clear { None } else { base };
            let updated: Project = client
                .call(projects::SET_BASE, &ProjectSetBaseParams { project, base })
                .await?;
            output.success(&updated, &[workspace_text::project_base_line(&updated)]);
        }
        ProjectCommand::Update {
            project,
            icon,
            clear_icon,
            refresh_icon,
        } => {
            let project = paths.selector(&project)?;
            if refresh_icon {
                require_refresh_capability(&client.welcome().capabilities)?;
            }
            let icon = match (icon, clear_icon) {
                (Some(spec), _) => Some(Some(project_icon::parse(&spec, &paths)?)),
                (None, true) => Some(None),
                (None, false) => None,
            };
            let updated: Project = client
                .call(
                    projects::UPDATE,
                    &ProjectUpdateParams {
                        project,
                        name: None,
                        icon,
                        refresh_icon,
                    },
                )
                .await?;
            output.success(&updated, &[workspace_text::project_icon_line(&updated)]);
        }
        ProjectCommand::InitGit { project } => {
            let project = paths.selector(&project)?;
            let initialized: Project = client
                .call(projects::INIT_GIT, &ProjectRef { project })
                .await?;
            output.success(
                &initialized,
                &[workspace_text::project_line(
                    &initialized,
                    "initialized Git for",
                )],
            );
        }
        ProjectCommand::Scripts { project, workspace } => {
            let params = scripts_params(&project, workspace.as_deref(), &paths)?;
            let shown: ProjectScripts = client.call(projects::SCRIPTS, &params).await?;
            output.success(
                &shown,
                &script_lines(&shown, &project, workspace.as_deref()),
            );
        }
        ProjectCommand::TrustScripts {
            project,
            workspace,
            hashes,
        } => {
            let params = scripts_params(&project, workspace.as_deref(), &paths)?;
            let mut shown: ProjectScripts = client.call(projects::SCRIPTS, &params).await?;
            if !hashes.is_empty() {
                for hash in &hashes {
                    let script = shown_with_hash(&shown, hash)?;
                    let trust = ProjectTrustScriptParams {
                        project: params.project.clone(),
                        kind: script.kind,
                        hash: script.hash.clone(),
                        workspace: params.workspace.clone(),
                    };
                    let _: ProjectScript = client.call(projects::TRUST_SCRIPT, &trust).await?;
                }
                shown = client.call(projects::SCRIPTS, &params).await?;
            }
            output.success(
                &shown,
                &script_lines(&shown, &project, workspace.as_deref()),
            );
        }
    }
    Ok(())
}

/// Refuses a service that does not offer `project-icon-refresh/1`: an older one would ignore `--refresh-icon` and keep the icon.
fn require_refresh_capability(offered: &[String]) -> Result<(), CliError> {
    if offered
        .iter()
        .any(|name| name == capabilities::PROJECT_ICON_REFRESH)
    {
        return Ok(());
    }
    Err(CliError::new(
        codes::SERVICE_CAPABILITY_MISSING,
        format!(
            "the service does not offer {}, so it predates --refresh-icon; restart it so it runs this version of MassOrca",
            capabilities::PROJECT_ICON_REFRESH
        ),
        exit::ERROR,
    ))
}

fn scripts_params(
    project: &str,
    workspace: Option<&str>,
    paths: &PathRules,
) -> Result<ProjectScriptsParams, CliError> {
    Ok(ProjectScriptsParams {
        project: paths.selector(project)?,
        workspace: workspace.map(|text| paths.selector(text)).transpose()?,
    })
}

/// The shown script whose hash is `hash`; trusting only what was shown keeps the owner's trust on the content read.
fn shown_with_hash<'a>(
    shown: &'a ProjectScripts,
    hash: &str,
) -> Result<&'a ProjectScript, CliError> {
    let wanted = hash.trim().to_ascii_lowercase();
    shown
        .scripts
        .iter()
        .find(|script| script.hash == wanted)
        .ok_or_else(|| {
            CliError::new(
                "usage.unknown_script_hash",
                format!(
                    "no script in {} has hash {hash}; run without --hash to see the scripts and their hashes",
                    shown.source
                ),
                exit::USAGE,
            )
        })
}

/// Each script with its hash and trust, then how to trust the ones that are not.
fn script_lines(shown: &ProjectScripts, project: &str, workspace: Option<&str>) -> Vec<String> {
    if shown.scripts.is_empty() {
        return vec![format!(
            "{} defines no setup or archive script",
            shown.source
        )];
    }
    let mut lines = vec![format!("scripts in {}", shown.source)];
    let from = workspace.map_or_else(String::new, |workspace| format!(" --workspace {workspace}"));
    for script in &shown.scripts {
        let state = if script.trusted {
            "trusted"
        } else if script.changed {
            "changed since it was trusted"
        } else {
            "not trusted"
        };
        lines.push(String::new());
        lines.push(format!(
            "{} script ({state}), sha256 {}:",
            script.kind.as_str(),
            script.hash
        ));
        lines.extend(script.script.lines().map(|line| format!("    {line}")));
        if !script.trusted {
            lines.push(format!(
                "trust it: massorca project trust-scripts {project}{from} --hash {}",
                script.hash
            ));
        }
    }
    lines
}

/// The protocol params for `project add`, with every path made absolute against the working directory.
fn add_params(args: ProjectAddArgs, paths: PathRules) -> Result<ProjectAddParams, CliError> {
    let kind = if args.folder {
        Some(ProjectKind::Folder)
    } else if args.git {
        Some(ProjectKind::Git)
    } else {
        None
    };
    let workspaces_root = args
        .workspaces_root
        .as_deref()
        .map(|path| paths.path(path))
        .transpose()?;
    let icon = args
        .icon
        .as_deref()
        .map(|spec| project_icon::parse(spec, &paths))
        .transpose()?;
    Ok(ProjectAddParams {
        icon,
        path: paths.path(&args.path)?,
        name: args.name,
        kind,
        workspaces_root,
    })
}

/// The protocol params for `project clone`: the folder defaults to the repository's name, made absolute here.
fn clone_params(args: ProjectCloneArgs, paths: PathRules) -> Result<ProjectCloneParams, CliError> {
    let dir = match args.dir {
        Some(dir) => dir,
        None if paths.is_remote() => {
            return Err(CliError::new(
                "usage.invalid_path",
                "give the folder to clone into as an absolute path on the remote host",
                exit::USAGE,
            ));
        }
        None => PathBuf::from(repository_folder(&args.url).ok_or_else(|| {
            CliError::new(
                "usage.invalid_path",
                format!(
                    "no folder name in {:?}; give the folder to clone into",
                    args.url
                ),
                exit::USAGE,
            )
        })?),
    };
    let workspaces_root = args
        .workspaces_root
        .as_deref()
        .map(|path| paths.path(path))
        .transpose()?;
    let icon = args
        .icon
        .as_deref()
        .map(|spec| project_icon::parse(spec, &paths))
        .transpose()?;
    Ok(ProjectCloneParams {
        url: args.url,
        path: paths.path(&dir)?,
        name: args.name,
        workspaces_root,
        icon,
        account: args.account.as_deref().map(parse_account).transpose()?,
    })
}

/// `host/login`, or a bare login on `github.com` (decision 0262). The service checks the names; this only splits them.
fn parse_account(text: &str) -> Result<GithubAccountRef, CliError> {
    let text = text.trim();
    let (host, login) = text.split_once('/').unwrap_or(("github.com", text));
    if host.is_empty() || login.is_empty() || login.contains('/') {
        return Err(CliError::new(
            "usage.invalid_account",
            format!(
                "{text:?} is not an account; give it as host/login, such as github.com/octo-user"
            ),
            exit::USAGE,
        ));
    }
    Ok(GithubAccountRef {
        host: host.to_owned(),
        login: login.to_owned(),
    })
}

fn account_line(shown: &ProjectGithubAccount) -> String {
    match &shown.account {
        Some(account) => format!(
            "project {} uses the GitHub account {}/{}",
            shown.project, account.host, account.login
        ),
        None => format!(
            "project {} has no GitHub account of its own; it uses the host's active gh account",
            shown.project
        ),
    }
}

fn repo_lines(list: &GhRepoList) -> Vec<String> {
    if list.repos.is_empty() {
        return vec!["no repositories".to_owned()];
    }
    let mut lines: Vec<String> = list
        .repos
        .iter()
        .map(|repo| {
            let visibility = if repo.private { "private" } else { "public" };
            format!("{}  {visibility}  {}", repo.full_name, repo.clone_url)
        })
        .collect();
    if let Some(next) = list.next_page {
        lines.push(format!("more: --page {next}"));
    }
    lines
}

/// The URL's last path segment without `.git`, as `git clone` names its folder; `None` when there is none.
fn repository_folder(url: &str) -> Option<String> {
    let trimmed = url.trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{parse_account, repository_folder};

    #[test]
    fn an_account_is_host_slash_login_or_a_bare_login_on_github() {
        let account = parse_account("ghe.example.invalid/octo-user").expect("host/login");
        assert_eq!(
            (account.host.as_str(), account.login.as_str()),
            ("ghe.example.invalid", "octo-user")
        );
        let bare = parse_account(" octo-user ").expect("a bare login");
        assert_eq!(
            (bare.host.as_str(), bare.login.as_str()),
            ("github.com", "octo-user")
        );
        for text in ["", "/u", "github.com/", "a/b/c"] {
            assert!(parse_account(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn the_folder_is_the_last_segment_of_the_url_without_git() {
        for (url, folder) in [
            ("https://git.example.invalid/acme/app.git", Some("app")),
            ("https://git.example.invalid/acme/app/", Some("app")),
            ("git@git.example.invalid:acme/tool.git", Some("tool")),
            ("git@git.example.invalid:tool", Some("tool")),
            ("file:///srv/repos/lib.git", Some("lib")),
            ("C:\\repos\\win.git", Some("win")),
            ("https://git.example.invalid/", Some("git.example.invalid")),
            ("/srv/.git", None),
            ("..", None),
        ] {
            assert_eq!(repository_folder(url).as_deref(), folder, "{url}");
        }
    }
}
