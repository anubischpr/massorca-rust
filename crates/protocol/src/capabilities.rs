//! Named, versioned feature groups. The server offers them in `welcome`; a client calls only the methods of offered groups.

pub const SERVICE: &str = "service/1";
/// Developer tools on the service's host: `service.tools` (PLAT-08, decision 0116).
pub const SERVICE_TOOLS: &str = "service-tools/1";
pub const PROJECTS: &str = "projects/1";
/// `project.init_git` (decision 0115): turning a folder project into a git project.
pub const PROJECT_INIT_GIT: &str = "project-init-git/1";
/// `project.clone` (decision 0201): cloning a git URL into a new folder on the host and registering it.
pub const PROJECT_CLONE: &str = "project-clone/1";
/// `project.update` (decision 0091): changing a project's icon.
pub const PROJECT_UPDATE: &str = "project-update/1";
/// The colour of a Lucide project icon (`ProjectIcon::Lucide` `color`): an older service would drop it silently.
pub const PROJECT_ICON_COLOR: &str = "project-icon-color/1";
/// `refresh_icon` on `project.update`: the project's icon is detected again, from its files and then its GitHub owner's
/// avatar (decision 0182). An older service would ignore the flag and keep the icon.
pub const PROJECT_ICON_REFRESH: &str = "project-icon-refresh/1";
/// Per-script trust of a project's `massorca.yaml` scripts (`project.scripts`, `project.trust_script`, decision 0095).
pub const SCRIPT_TRUST: &str = "script-trust/1";
pub const WORKSPACES: &str = "workspaces/1";
/// Renaming a workspace and setting its comment (`workspace.update`).
pub const WORKSPACE_UPDATE: &str = "workspace-update/1";
/// Checking a workspace's folder and its git registration (`workspace.check`).
pub const WORKSPACE_CHECK: &str = "workspace-check/1";
/// The containing-workspace lookup (`workspace.current`), offered apart so a client knows the service answers it.
pub const WORKSPACE_CURRENT: &str = "workspace-current/1";
/// `unique_name` on `workspace.create`: a taken name, branch or folder moves on to the next free `name-N`.
pub const WORKSPACE_UNIQUE_NAME: &str = "workspace-unique-name/1";
/// `workspace.rename` (decision 0111): replacing a name the service chose, and its branch.
pub const WORKSPACE_RENAME: &str = "workspace-rename/1";
/// `startup_agent` on `workspace.create`: an agent started in the workspace the create makes, in the same call (decision
/// 0175). The same capability offers `account` on `agent.start`, which names the account a start uses.
pub const WORKSPACE_STARTUP_AGENT: &str = "workspace-startup-agent/1";
/// `in_place` on `workspace.create` (decision 0112): the project's own checkout becomes its workspace, and removal only forgets it.
pub const WORKSPACE_IN_PLACE: &str = "workspace-in-place/1";
/// `workspace.stop_runs`: stopping every agent run and terminal of a workspace while the workspace stays.
pub const WORKSPACE_STOP_RUNS: &str = "workspace-stop-runs/1";
/// `workspace.archive`, `workspace.unarchive` and `include_archived` on `workspace.list` (decision 0187).
pub const WORKSPACE_ARCHIVE: &str = "workspace-archive/1";
/// `workspace.pin` and `workspace.unpin` (decision 0187): a pin is stored, and no listing is ordered by it.
pub const WORKSPACE_PIN: &str = "workspace-pin/1";
/// `workspace.set_parent`, the `parent` field of a workspace and the `parent` filter of `workspace.list` (decision 0202).
pub const WORKSPACE_LINEAGE: &str = "workspace-lineage/1";
/// Manual one-line row name (`row_name`) on `Workspace` and `WorkspaceUpdateParams` (decision 0230).
pub const WORKSPACE_ROW_NAME: &str = "workspace-row-name/1";
pub const EVENTS: &str = "events/1";
pub const CONFIG: &str = "config/1";
/// Paired devices and pairing offers (decision 0041).
pub const DEVICES: &str = "devices/1";
/// The network listener's state (decision 0040).
pub const NETWORK: &str = "network/1";
/// `addresses` on `pairing.create`: the offer lists the addresses the caller gives instead of the bound listeners.
pub const PAIRING_ADDRESS: &str = "pairing-address/1";
/// `pairing.cancel` and `offer_id` on a created offer: retiring a pending offer before it expires.
pub const PAIRING_CANCEL: &str = "pairing-cancel/1";
/// Terminal methods (`terminal.*`) and the attach stream.
pub const TERMINALS: &str = "terminals/1";
/// `terminal.wait`: a bounded wait for a terminal's exit (decision 0087).
pub const TERMINAL_WAIT: &str = "terminal-wait/1";
/// `include_secrets` on `terminal.create`: injects global and project vault secrets into a host-admin terminal
/// (decision 0232). A service without it would ignore the field, so the client refuses before sending.
pub const TERMINAL_SECRETS_ENV: &str = "terminal-secrets-env/1";
/// `terminal.ref_add`, `terminal.ref_remove` and `references` on `terminal.list`: cross-workspace terminal references
/// (decision 0231).
pub const TERMINAL_REFERENCE: &str = "terminal-reference/1";
/// Standalone per-profile terminal host (`terminal-host/1`, decision 0240): plain terminals survive `service restart`.
pub const TERMINAL_HOST: &str = "terminal-host/1";
/// Binary frame kinds beyond JSON; terminal output rides on frame kind `0x02`.
pub const BINARY_FRAMES: &str = "binary-frames/1";
/// Agent methods (`agent.*`) and the agent watch stream (decision 0057).
pub const AGENTS: &str = "agents/1";
/// Agent permission modes (decision 0083): `permission_mode` on `agent.start`, `agent.delegate` and `agent.resume`, the
/// session's `permission_mode` and `mode_confirmed`, and `agent.set_mode`.
pub const AGENT_MODES: &str = "agent-modes/1";
/// The prompt queue (`agent.queue*`, decision 0084): queued prompts that the service delivers when the agent is ready.
pub const AGENT_QUEUE: &str = "agent-queue/1";
/// Seen state of an agent's attention states: `seen_at_ms` on a session's activity, and `agent.mark_seen`.
pub const AGENT_SEEN: &str = "agent-seen/1";
/// Release and retain of an agent session, and its archived output (`agent.release`, `agent.retain`, `agent.archive`,
/// decision 0090).
pub const AGENT_RELEASE: &str = "agent-release/1";
/// Archive and delete of an agent session (decision 0163): `agent.archive_session`, the session's `archived`,
/// `include_archived` on `agent.list`, `remove_workspace` and `force` on `agent.forget`, and `agent.forget_preview`.
pub const AGENT_ARCHIVE: &str = "agent-archive/1";
/// `agent.start` without a `workspace`: the session runs in the conversations folder, in a folder of its own (decision
/// 0094).
pub const AGENT_NO_PROJECT: &str = "agent-no-project/1";
/// `model` and `effort` on `agent.start` (decision 0094): passed to the flags the kind declares for them.
pub const AGENT_OPTIONS: &str = "agent-options/1";
/// `attachments` on `agent.prompt` and `agent.queue` (decision 0172): files of the session's workspace sent with a prompt,
/// typed as mentions on a terminal run and sent with a chat run.
pub const AGENT_PROMPT_ATTACHMENTS: &str = "agent-prompt-attachments/1";
/// `agent.set_options` (decision 0171): a session's `model`, `effort` and `fast` change while it runs, typed into the run
/// where its kind declares a live command for them, and kept for the session's next resume otherwise.
pub const AGENT_OPTIONS_LIVE: &str = "agent-options-live/1";
/// `agent.settings.get`, `agent.settings.set` and `agent.settings.clear` (decision 0174): a kind's standing program,
/// arguments and environment, applied to every terminal and chat run of the kind.
pub const AGENT_SETTINGS: &str = "agent-settings/1";
/// `fast` on `agent.start` and `fast` on the kinds, models and sessions (decision 0165): fast mode passed to the settings the
/// kind declares for it.
pub const AGENT_FAST: &str = "agent-fast/1";
/// `agent.fork` (decision 0168): a new session from a copy of an exited session's conversation, by the kind's fork form.
pub const AGENT_FORK: &str = "agent-fork/1";
/// `model`, `effort` and `fast` on `agent.delegate` (decision 0055, amended 2026-11-30): the child starts with them, checked
/// against its own kind as `agent.start` checks them. A host without it ignores the fields.
pub const AGENT_DELEGATE_OPTIONS: &str = "agent-delegate-options/1";
/// Automatic quota-headroom routing on `agent.delegate` and opt-in `team.delegate` (`auto` param and `routing` result,
/// decision 0247). A host without it would ignore `auto` and fall back to the parent kind or keyword matching.
pub const AUTO_ROUTE: &str = "auto-route/1";
/// Structured chat sessions (`agent.chat.*`, decision 0101): `agent.chat.start`, the transcript stream, history paging,
/// approvals and interrupt, and `chat` on `agent.kinds`. Not offered until the service runs chat sessions.
pub const AGENT_CHAT: &str = "agent-chat/1";
/// `live_input` on a session view (decision 0263): whether a message sent while a chat turn runs reaches the agent at
/// once, as a forced `agent.prompt`, without interrupting the turn. A service without it never sets the field.
pub const AGENT_LIVE_INPUT: &str = "agent-live-input/1";
/// Import source detection (decision 0097): `agent.accounts.import_candidates`, and `agent.accounts.import` without
/// `from`, which copies each declared file from where the kind's CLI keeps it.
pub const AGENT_IMPORT_DETECT: &str = "agent-import-detect/1";
/// `agent.models`: the models a kind's picker offers for an account, declared and listed by its vendor CLI (decision 0166).
pub const AGENT_MODELS: &str = "agent-models/1";
/// Chat titles (`agent.generate_title`, decision 0167): a short title named from a chat's first prompt and reply by a
/// one-shot run of the kind.
pub const AGENT_TITLE: &str = "agent-title/1";
pub const GIT: &str = "git/1";
/// `project` on `git.branches`: a git project's own checkout, listed with no workspace.
pub const GIT_PROJECT_BRANCHES: &str = "git-project-branches/1";
/// The hosting identity of a repository's remotes (`git.remotes`, decision 0114).
pub const GIT_REMOTE_IDENTITY: &str = "git-remote-identity/1";
/// `git.commit_message`: a commit message for a workspace's changes, written by a one-shot run of its session's agent.
pub const GIT_COMMIT_MESSAGE: &str = "git-commit-message/1";
/// `git.rebase_base`: rebasing a worktree's branch onto its base branch (decision 0181).
pub const GIT_REBASE_BASE: &str = "git-rebase-base/1";
/// The hosted review methods (`hosted_review.*`): a branch's pull or merge request, creating one, and whether one can be created (decision 0186).
pub const HOSTED_REVIEW: &str = "hosted-review/1";
/// `hosted_review.provider_status`: the sign-in status of the host's `gh` and `glab`, read-only (decision 0188).
pub const HOSTED_REVIEW_STATUS: &str = "hosted-review-status/1";
/// `hosted_review.rate_limit` and the last known mark on `hosted_review.for_branch`: the host's `gh` request budget and
/// the pause after a rate-limit refusal (decision 0189).
pub const HOSTED_REVIEW_PACING: &str = "hosted-review-pacing/1";
/// `hosted_review.enqueue_refresh`, `hosted_review.refresh_now` and the `hosted_review.changed` topic: the paced
/// background refresh of branch reviews (decision 0200).
pub const HOSTED_REVIEW_REFRESH: &str = "hosted-review-refresh/1";
/// The secret vault (`secret.*`, decision 0071).
pub const SECRETS: &str = "secrets/1";
/// Bot Teams methods (`team.*`, `task.*`) and the `team.changed` and `task.changed` topics (decision 0072).
pub const TEAMS: &str = "teams/1";
/// A team's Conference room (`team.room_list`, `team.room_post`) and the `team.room_changed` topic (decision 0102).
pub const TEAM_ROOM: &str = "team-room/1";
/// Choice cards in a team's room: the optional `card` field of a room line and `team.room_answer` (decision 0121). A
/// host that has it also keeps `team-room/1`.
pub const TEAM_ROOM_CARDS: &str = "team-room/2";
/// Conversation replies in a team's room: `ask` and `reply_to` of `team.room_post`, and the `quoted` and `typing` fields
/// of `team.room_list` (decision 0122). A host that has it also keeps `team-room/1` and `team-room/2`.
pub const TEAM_ROOM_REPLIES: &str = "team-room/3";
/// Request routing and typed mentions in a team's room: `route` of `team.room_post`, `@team:`, `@project:` and `@file:`
/// mentions, `team.room_mentions` and `team.room_resolve` (AUTO-13). A host that has it also keeps `team-room/1` to `/3`.
pub const TEAM_ROOM_ROUTING: &str = "team-room/4";
/// Bot delegation (`team.delegate`, `team.delegation_tree`, decision 0128). A host that has it also keeps `teams/1`.
pub const TEAM_DELEGATE: &str = "team-delegate/1";
/// Extension install and management (`extensions.*`, decision 0062).
pub const EXTENSIONS: &str = "extensions/1";
/// Rolling a package back to the version its update replaced (`extensions.rollback`).
pub const EXTENSIONS_ROLLBACK: &str = "extensions-rollback/1";
/// Updating a host program a tool package installed (`extensions.program_update_review`, `extensions.program_update`,
/// decision 0151).
pub const EXTENSIONS_PROGRAMS: &str = "extensions-programs/1";
/// Checking installed vs. latest versions of host programs and agent CLIs (`extensions.program_updates.check`,
/// decision 0265).
pub const EXTENSIONS_PROGRAM_UPDATES: &str = "extensions-program-updates/1";
/// Reinstalling a host program with its vendor's own commands (`extensions.program_reinstall_review`,
/// `extensions.program_reinstall`, decision 0155).
pub const EXTENSIONS_REINSTALL: &str = "extensions-reinstall/1";
/// What each owner registered on the tool, skill, view, theme and status-rule points (`extensions.points`, decision 0153).
pub const EXTENSION_POINTS: &str = "extension-points/1";
/// Additive `mcp_servers`, `agent_hooks`, `instructions`, `output_styles` and `subagents` fields on `extensions.points`.
/// A host offering it also keeps `extension-points/1`.
pub const EXTENSION_POINTS_V2: &str = "extension-points/2";
/// Per-package extension settings (`extensions.settings.get`, `extensions.settings.set`).
pub const EXTENSION_SETTINGS: &str = "extension-settings/1";
/// Usage and limits of each agent account, read on the host that runs the agent (`usage.list`, `usage.refresh` and the
/// `usage.changed` topic, decision 0154).
pub const USAGE: &str = "usage/1";
/// Local conversation history of Claude Code and Codex, read from their session logs (`history.list`, `history.show`,
/// decision 0157).
pub const HISTORY: &str = "history/1";
/// Importing a local Claude Code or Codex conversation into a workspace (`history.import`, decision 0246).
pub const HISTORY_IMPORT: &str = "history-import/1";
/// The run log of a package (`extensions.log`).
pub const EXTENSIONS_LOG: &str = "extensions-log/1";
/// Skill discovery (`skills.discover`, SKL-01): the skills agent tools and registered folders keep on this host.
pub const SKILLS: &str = "skills/1";
/// Skill placement (`skills.place`, `skills.unplace`, `skills.managed`, SKL-02): copies of skills in agent tools' folders.
pub const SKILLS_PLACE: &str = "skills-place/1";
/// Workspace scope for placements and the agent switch (`skills.agents`, decision 0150). A client sends `scope: workspace`
/// only to a service that offers it.
pub const SKILLS_PLACE_SCOPES: &str = "skills-place/2";
/// The skills MassOrca ships (`skills.bundled.list`, `skills.bundled.install`, `skills.bundled.refresh`, SKL-04).
pub const SKILLS_BUNDLED: &str = "skills-bundled/1";
/// Safe local skill deletion and trash recovery (`skills.delete_preview`, `skills.delete`, `skills.trash.*`, SKL-14).
pub const SKILLS_DELETE: &str = "skills-delete/1";
/// Hosted-service connections (`marketplace.service.*`, SKL-35, decision 0097).
pub const SERVICES: &str = "services/1";
/// Figures read on the host that runs the service: `host.memory` (decision 0081).
pub const HOST: &str = "host/1";
/// Self-update over the paired link: `host.update_*` (decision 0132). A host with no supervisor refuses `update.unsupported`.
pub const SELF_UPDATE: &str = "self-update/1";
/// Port forwards to loopback ports on the host (`host.forward*`, decision 0131): needs `binary-frames/1` too.
pub const PORT_FORWARD: &str = "port-forward/1";
/// A workspace's files, read-only and held inside its root (`file.list`, `file.read`, decision 0136).
pub const FILES: &str = "files/1";
/// Reads of a file a chat's journal records as written by one of its tools (`file.read_recorded`, REM-27).
pub const FILES_RECORDED: &str = "files-recorded/1";
/// Workspace file search by name and path (`file.search`, decision 0185). Not offered by a service that predates it.
pub const FILE_SEARCH: &str = "file-search/1";
/// The command table: `commands.describe`, which lists every command with its method, permission and parameters.
pub const COMMANDS: &str = "commands/1";
/// Scheduled automation definitions (`automation.*`, decision 0123). Not offered by a service that predates them.
pub const AUTOMATIONS: &str = "automations/1";
/// The Calendar (`calendar.occurrences`, decision 0124). Not offered by a service that predates it.
pub const CALENDAR: &str = "calendar/1";
/// Automation runs (`automation.run_now`, `automation.runs` and the `automation.changed` topic, decision 0125). A host
/// that has it also keeps `automations/1`.
pub const AUTOMATION_RUNS: &str = "automation-runs/1";
/// Automation destinations (decision 0127): `destination` on create, update and show, and the refusals of a run.
pub const AUTOMATION_DESTINATIONS: &str = "automation-destinations/1";
/// Extra arguments and session reuse for automation runs (AUTO-06).
pub const AUTOMATION_LAUNCH: &str = "automation-launch/1";
/// Automation owners (AUTO-08): `owner` on each automation, `orphan_count` on the list, and `expected_owner` on
/// `automation.update` and `automation.run_now`, refused with a typed conflict when it is not the owner now.
pub const AUTOMATION_OWNERS: &str = "automation-owners/1";
/// `expected_owner` on `automation.enable`, `automation.disable` and `automation.rm`, checked inside the write, and no
/// enable of an orphan (AUTO-08). A host with only `automation-owners/1` ignores the field.
pub const AUTOMATION_OWNER_FENCE: &str = "automation-owner-fence/1";
/// Messages between the bots of a delegation (`team.message_send`, `team.message_reply`, `team.inbox`, decision 0129).
pub const TEAM_MESSAGES: &str = "team-messages/1";
/// Bot Teams Swarm Mode (`team.swarm_*`, `team.system_role_*`, `team.mission_*`, decision 0250): system roles,
/// ephemeral dynamic workers, lane queue, git worktree isolation/bring-back, and lightweight monitor.
pub const TEAM_SWARM: &str = "team-swarm/1";
/// Workspace Swarm Mode (`workspace.swarm.*`): `/massorca:swarm` coordinator, persistent board, ephemeral workers, and monitor.
pub const WORKSPACE_SWARM: &str = "workspace-swarm/1";
/// Orchestration Runs and their tasks (`orchestration.*`, CLI-12, decision 0190), apart from the Bot Teams Board. A CLI
/// refuses an orchestration mutation with `orchestration.migration_required` when the host does not offer it.
pub const ORCHESTRATION: &str = "orchestration/1";
/// Teamwork orchestration v2: milestones, group messaging, decision gates, blocking `ask`, artifacts, and
/// dispatch-fenced `worker_done` (decision 0259). A host offering it also keeps `orchestration/1`.
pub const ORCHESTRATION_V2: &str = "orchestration/2";
/// Autonomous Teamwork supervision, flat worker dispatch, and Orchestrator rotation (decision 0259).
/// A host offering it also keeps `orchestration/1` and `orchestration/2`.
pub const TEAMWORK: &str = "teamwork/1";
/// Agent run identity (decision 0191): a local `hello.auth` may carry a run's session and token, and the connection then
/// acts as that run, which may create sessions, workspaces and terminals only in its own project. A client without it
/// acts as the owner, as before.
pub const AGENT_RUN_IDENTITY: &str = "agent-run-identity/1";
/// `marketplace.catalog.audit` (SKL-43): every Marketplace row on the host, with whether its page opens. Read only.
pub const MARKETPLACE_AUDIT: &str = "marketplace-audit/1";
/// Live embedded browser control (`browser.*`): list tabs, inspect DOM, navigate, and evaluate JS on MassOrca Desktop.
pub const BROWSER: &str = "browser/1";
/// The GitHub CLI account of a project (decision 0262): `account` on `project.clone`, and `project.github_account.get` and
/// `.set`. The service applies the account per invocation to the project's clone and `gh` calls, never by switching the
/// host's active `gh` account. A client refuses a clone with an account when the host does not offer it.
pub const PROJECT_GITHUB_ACCOUNT: &str = "project-github-account/1";
/// `marketplace.service.gh_repos` (decision 0262): the repositories of one host `gh` account. Read only; no token leaves.
pub const GH_REPOS: &str = "gh-repos/1";
