//! Typed helpers over the `teams/1` methods: teams, their bots, projects and memory, the Board, and the tasks on it
//! (decision 0072).

use massorca_protocol::methods::tasks::{
    self, Task, TaskCreateParams, TaskList, TaskListParams, TaskRef, TaskStopParams,
    TaskUpdateParams,
};
use massorca_protocol::methods::team_room::{
    self, RoomMentions, TeamInbox, TeamInboxParams, TeamMessageReplyParams, TeamMessageSendParams,
    TeamMessageSent, TeamRoomAnswerParams, TeamRoomAnswered, TeamRoomList, TeamRoomListParams,
    TeamRoomMentionsParams, TeamRoomPostParams, TeamRoomPosted, TeamRoomResolveParams,
};
use massorca_protocol::methods::teams::{
    self, Board, BoardParams, Bot, BotAddParams, BotList, BotRemoveParams, BotUpdateParams,
    DelegationList, DelegationTree, MissionTask, Routine, RoutineAddParams, RoutineList,
    RoutineRef, RoutineRun, RoutineRunList, RoutineRunsParams, RoutineUpdateParams, Team,
    TeamCreateParams, TeamDelegateParams, TeamDelegated, TeamList, TeamMemoryAddParams,
    TeamMemoryLine, TeamMemoryList, TeamMemoryListParams, TeamMemoryRemoveParams, TeamMission,
    TeamMissionList, TeamMissionListParams, TeamMissionRef, TeamProject, TeamProjectAddParams,
    TeamProjectArchiveParams, TeamProjectLinkParams, TeamProjectList, TeamProjectRemoveParams,
    TeamProjectShowParams, TeamProjectUpdateParams, TeamRef, TeamRemoveParams,
    TeamSwarmBringBackParams, TeamSwarmConfig, TeamSwarmConfigUpdateParams,
    TeamSwarmEscalateParams, TeamSwarmState, TeamSwarmWorkerList, TeamSwarmWorkerListParams,
    TeamSystemRole, TeamSystemRoleList, TeamSystemRoleUpdateParams, TeamUpdateParams,
};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// `team.create`: creates a team.
    pub async fn team_create(&self, params: &TeamCreateParams) -> Result<Team, ClientError> {
        self.call(teams::CREATE, params).await
    }

    /// `team.list`: every team, ordered by name.
    pub async fn team_list(&self) -> Result<TeamList, ClientError> {
        self.call(teams::LIST, &()).await
    }

    /// `team.show`: one team, selected by id or name.
    pub async fn team_show(&self, params: &TeamRef) -> Result<Team, ClientError> {
        self.call(teams::SHOW, params).await
    }

    /// `team.update`: changes the fields given.
    pub async fn team_update(&self, params: &TeamUpdateParams) -> Result<Team, ClientError> {
        self.call(teams::UPDATE, params).await
    }

    /// `team.rm`: removes a team with its bots, projects and tasks; refused while a task runs unless forced.
    pub async fn team_remove(&self, params: &TeamRemoveParams) -> Result<Team, ClientError> {
        self.call(teams::REMOVE, params).await
    }

    /// `team.bot_list`: the bots of a team, in creation order.
    pub async fn team_bot_list(&self, params: &TeamRef) -> Result<BotList, ClientError> {
        self.call(teams::BOT_LIST, params).await
    }

    /// `team.bot_add`: adds a bot to a team.
    pub async fn team_bot_add(&self, params: &BotAddParams) -> Result<Bot, ClientError> {
        self.call(teams::BOT_ADD, params).await
    }

    /// `team.bot_update`: changes the fields of a bot that are given.
    pub async fn team_bot_update(&self, params: &BotUpdateParams) -> Result<Bot, ClientError> {
        self.call(teams::BOT_UPDATE, params).await
    }

    /// `team.bot_rm`: removes a bot; refused while it owns open tasks unless they are unassigned.
    pub async fn team_bot_remove(&self, params: &BotRemoveParams) -> Result<Bot, ClientError> {
        self.call(teams::BOT_REMOVE, params).await
    }

    /// `team.project_list`: the projects of a team, in creation order.
    pub async fn team_project_list(
        &self,
        params: &TeamRef,
    ) -> Result<TeamProjectList, ClientError> {
        self.call(teams::PROJECT_LIST, params).await
    }

    /// `team.project_add`: adds a project to a team.
    pub async fn team_project_add(
        &self,
        params: &TeamProjectAddParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_ADD, params).await
    }

    /// `team.project_update`: changes the fields of a project that are given.
    pub async fn team_project_update(
        &self,
        params: &TeamProjectUpdateParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_UPDATE, params).await
    }

    /// `team.project_rm`: removes a project; its tasks stay on the Board without it.
    pub async fn team_project_remove(
        &self,
        params: &TeamProjectRemoveParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_REMOVE, params).await
    }

    /// `team.project_show`: one project of a team, by id or exact name.
    pub async fn team_project_show(
        &self,
        params: &TeamProjectShowParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_SHOW, params).await
    }

    /// `team.project_link_team`: links a sibling team to a project.
    pub async fn team_project_link_team(
        &self,
        params: &TeamProjectLinkParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_LINK_TEAM, params).await
    }

    /// `team.project_unlink_team`: unlinks a sibling team from a project (refuses the owner team).
    pub async fn team_project_unlink_team(
        &self,
        params: &TeamProjectLinkParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_UNLINK_TEAM, params).await
    }

    /// `team.project_archive`: archives or unarchives a team project.
    pub async fn team_project_archive(
        &self,
        params: &TeamProjectArchiveParams,
    ) -> Result<TeamProject, ClientError> {
        self.call(teams::PROJECT_ARCHIVE, params).await
    }

    /// `team.board`: a team's Board, or one project's, in four columns.
    pub async fn team_board(&self, params: &BoardParams) -> Result<Board, ClientError> {
        self.call(teams::BOARD, params).await
    }

    /// `team.room_list`: a team's Conference room, oldest first (capability `team-room/1`).
    pub async fn team_room_list(
        &self,
        params: &TeamRoomListParams,
    ) -> Result<TeamRoomList, ClientError> {
        self.call(team_room::ROOM_LIST, params).await
    }

    /// `team.room_post`: posts a line to a team's room, as a person (it becomes a task) or as one bot.
    pub async fn team_room_post(
        &self,
        params: &TeamRoomPostParams,
    ) -> Result<TeamRoomPosted, ClientError> {
        self.call(team_room::ROOM_POST, params).await
    }

    /// `team.delegate`: a bot's run hands a task to a teammate as a child of its own task (decision 0128). Capability
    /// `team-delegate/1`; `auto` also needs `auto-route/1` (decision 0247).
    pub async fn team_delegate(
        &self,
        params: &TeamDelegateParams,
    ) -> Result<TeamDelegated, ClientError> {
        if params.auto {
            super::typed_calls::require_offered_pub(
                self.has_capability(massorca_protocol::capabilities::AUTO_ROUTE),
                massorca_protocol::capabilities::AUTO_ROUTE,
                "automatic routing for a delegated child",
            )?;
        }
        self.call(teams::DELEGATE, params).await
    }

    /// `team.delegation_tree`: a task and the children it delegated, oldest first (capability `team-delegate/1`).
    pub async fn team_delegation_tree(
        &self,
        params: &TaskRef,
    ) -> Result<DelegationTree, ClientError> {
        self.call(teams::DELEGATION_TREE, params).await
    }

    /// `team.delegation_list`: every delegated child of a team's tasks, for the Conference room (capability `team-delegate/1`).
    pub async fn team_delegation_list(
        &self,
        params: &TeamRef,
    ) -> Result<DelegationList, ClientError> {
        self.call(teams::DELEGATION_LIST, params).await
    }

    /// `team.message_send`: a bot's run messages its parent's or a child's bot (decision 0129). Capability
    /// `team-messages/1`.
    pub async fn team_message_send(
        &self,
        params: &TeamMessageSendParams,
    ) -> Result<TeamMessageSent, ClientError> {
        self.call(team_room::MESSAGE_SEND, params).await
    }

    /// `team.message_reply`: answers a message in the run's inbox on its thread (capability `team-messages/1`).
    pub async fn team_message_reply(
        &self,
        params: &TeamMessageReplyParams,
    ) -> Result<TeamMessageSent, ClientError> {
        self.call(team_room::MESSAGE_REPLY, params).await
    }

    /// `team.inbox`: the run's unread messages, oldest first (capability `team-messages/1`).
    pub async fn team_inbox(&self, params: &TeamInboxParams) -> Result<TeamInbox, ClientError> {
        self.call(team_room::INBOX, params).await
    }

    /// `team.room_answer`: answers a room's choice card once (decision 0121).
    pub async fn team_room_answer(
        &self,
        params: &TeamRoomAnswerParams,
    ) -> Result<TeamRoomAnswered, ClientError> {
        self.call(team_room::ROOM_ANSWER, params).await
    }

    /// `team.room_mentions`: what an `@` typed so far in a room line can name (AUTO-13).
    pub async fn team_room_mentions(
        &self,
        params: &TeamRoomMentionsParams,
    ) -> Result<RoomMentions, ClientError> {
        self.call(team_room::ROOM_MENTIONS, params).await
    }

    /// `team.room_resolve`: what each mention of a room line names (AUTO-13).
    pub async fn team_room_resolve(
        &self,
        params: &TeamRoomResolveParams,
    ) -> Result<RoomMentions, ClientError> {
        self.call(team_room::ROOM_RESOLVE, params).await
    }

    /// `team.memory_list`: a team's memory lines, or one bot's, newest first.
    pub async fn team_memory_list(
        &self,
        params: &TeamMemoryListParams,
    ) -> Result<TeamMemoryList, ClientError> {
        self.call(teams::MEMORY_LIST, params).await
    }

    /// `team.memory_add`: adds a line to a team's memory, or to one bot's.
    pub async fn team_memory_add(
        &self,
        params: &TeamMemoryAddParams,
    ) -> Result<TeamMemoryLine, ClientError> {
        self.call(teams::MEMORY_ADD, params).await
    }

    /// `team.memory_rm`: removes a memory line of a team; the line is returned.
    pub async fn team_memory_remove(
        &self,
        params: &TeamMemoryRemoveParams,
    ) -> Result<TeamMemoryLine, ClientError> {
        self.call(teams::MEMORY_REMOVE, params).await
    }

    /// `task.create`: creates a task on a team's Board.
    pub async fn task_create(&self, params: &TaskCreateParams) -> Result<Task, ClientError> {
        self.call(tasks::CREATE, params).await
    }

    /// `task.list`: the tasks that match the filters given, oldest first.
    pub async fn task_list(&self, params: &TaskListParams) -> Result<TaskList, ClientError> {
        self.call(tasks::LIST, params).await
    }

    /// `task.show`: one task, selected by id.
    pub async fn task_show(&self, params: &TaskRef) -> Result<Task, ClientError> {
        self.call(tasks::SHOW, params).await
    }

    /// `task.update`: changes the fields of a task that are given.
    pub async fn task_update(&self, params: &TaskUpdateParams) -> Result<Task, ClientError> {
        self.call(tasks::UPDATE, params).await
    }

    /// `task.start`: starts the task's bot on it in the team's folder workspace; a failed start keeps it Open with `error`.
    pub async fn task_start(&self, params: &TaskRef) -> Result<Task, ClientError> {
        self.call(tasks::START, params).await
    }

    /// `task.done`: marks a task done by hand; refused while its agent session runs.
    pub async fn task_done(&self, params: &TaskRef) -> Result<Task, ClientError> {
        self.call(tasks::DONE, params).await
    }

    /// `task.reopen`: clears a task's outcome and error; refused while its agent session runs.
    pub async fn task_reopen(&self, params: &TaskRef) -> Result<Task, ClientError> {
        self.call(tasks::REOPEN, params).await
    }

    /// `task.stop`: stops the agent session a task runs in; the task keeps the session and shows Stopped.
    pub async fn task_stop(&self, params: &TaskStopParams) -> Result<Task, ClientError> {
        self.call(tasks::STOP, params).await
    }

    /// `task.rm`: removes a task; refused while its agent session runs.
    pub async fn task_remove(&self, params: &TaskRef) -> Result<Task, ClientError> {
        self.call(tasks::REMOVE, params).await
    }

    /// `team.routine_list`: a team's routines, in creation order.
    pub async fn team_routine_list(&self, params: &TeamRef) -> Result<RoutineList, ClientError> {
        self.call(teams::ROUTINE_LIST, params).await
    }

    /// `team.routine_add`: adds a routine that starts a bot on a task each time it is due.
    pub async fn team_routine_add(
        &self,
        params: &RoutineAddParams,
    ) -> Result<Routine, ClientError> {
        self.call(teams::ROUTINE_ADD, params).await
    }

    /// `team.routine_update`: changes the fields of a routine that are given.
    pub async fn team_routine_update(
        &self,
        params: &RoutineUpdateParams,
    ) -> Result<Routine, ClientError> {
        self.call(teams::ROUTINE_UPDATE, params).await
    }

    /// `team.routine_rm`: removes a routine and its runs; the runs' tasks stay.
    pub async fn team_routine_remove(&self, params: &RoutineRef) -> Result<Routine, ClientError> {
        self.call(teams::ROUTINE_REMOVE, params).await
    }

    /// `team.routine_pause`: pauses a routine; it has no next run until resumed.
    pub async fn team_routine_pause(&self, params: &RoutineRef) -> Result<Routine, ClientError> {
        self.call(teams::ROUTINE_PAUSE, params).await
    }

    /// `team.routine_resume`: resumes a routine from now; runs missed while paused are not made up.
    pub async fn team_routine_resume(&self, params: &RoutineRef) -> Result<Routine, ClientError> {
        self.call(teams::ROUTINE_RESUME, params).await
    }

    /// `team.routine_runs`: a routine's runs, newest first.
    pub async fn team_routine_runs(
        &self,
        params: &RoutineRunsParams,
    ) -> Result<RoutineRunList, ClientError> {
        self.call(teams::ROUTINE_RUNS, params).await
    }

    /// `team.routine_run`: makes one run now, without moving the schedule.
    pub async fn team_routine_run(&self, params: &RoutineRef) -> Result<RoutineRun, ClientError> {
        self.call(teams::ROUTINE_RUN, params).await
    }

    /// `team.swarm_show`: full Swarm Mode state (system roles, concurrency cap, missions, ephemeral workers, queue).
    pub async fn team_swarm_show(&self, params: &TeamRef) -> Result<TeamSwarmState, ClientError> {
        self.call(teams::SWARM_SHOW, params).await
    }

    /// `team.swarm_config_update`: updates per-team Swarm Mode settings such as concurrency cap.
    pub async fn team_swarm_config_update(
        &self,
        params: &TeamSwarmConfigUpdateParams,
    ) -> Result<TeamSwarmConfig, ClientError> {
        self.call(teams::SWARM_CONFIG_UPDATE, params).await
    }

    /// `team.system_role_list`: lists fixed non-deletable system roles (`Coordinator`, `Monitor`).
    pub async fn team_system_role_list(
        &self,
        params: &TeamRef,
    ) -> Result<TeamSystemRoleList, ClientError> {
        self.call(teams::SYSTEM_ROLE_LIST, params).await
    }

    /// `team.system_role_update`: updates configuration (`character`, `kind`, `model`, `effort`, `enabled`) for a system role.
    pub async fn team_system_role_update(
        &self,
        params: &TeamSystemRoleUpdateParams,
    ) -> Result<TeamSystemRole, ClientError> {
        self.call(teams::SYSTEM_ROLE_UPDATE, params).await
    }

    /// `team.mission_list`: lists Swarm missions / work groups for a team.
    pub async fn team_mission_list(
        &self,
        params: &TeamMissionListParams,
    ) -> Result<TeamMissionList, ClientError> {
        self.call(teams::MISSION_LIST, params).await
    }

    /// `team.mission_show`: shows one Swarm mission with its tasks and ephemeral workers.
    pub async fn team_mission_show(
        &self,
        params: &TeamMissionRef,
    ) -> Result<TeamMission, ClientError> {
        self.call(teams::MISSION_SHOW, params).await
    }

    /// `team.mission_cancel`: cancels a Swarm mission, closes queued tasks and archives ephemeral workers.
    pub async fn team_mission_cancel(
        &self,
        params: &TeamMissionRef,
    ) -> Result<TeamMission, ClientError> {
        self.call(teams::MISSION_CANCEL, params).await
    }

    /// `team.swarm_worker_list`: lists ephemeral dynamic workers for a team or mission.
    pub async fn team_swarm_worker_list(
        &self,
        params: &TeamSwarmWorkerListParams,
    ) -> Result<TeamSwarmWorkerList, ClientError> {
        self.call(teams::SWARM_WORKER_LIST, params).await
    }

    /// `team.swarm_escalate`: called by a bot run to escalate work to Coordinator.
    pub async fn team_swarm_escalate(
        &self,
        params: &TeamSwarmEscalateParams,
    ) -> Result<TeamMission, ClientError> {
        self.call(teams::SWARM_ESCALATE, params).await
    }

    /// `team.swarm_bring_back`: merges or retries bring-back of a finished mission task's isolated worktree.
    pub async fn team_swarm_bring_back(
        &self,
        params: &TeamSwarmBringBackParams,
    ) -> Result<MissionTask, ClientError> {
        self.call(teams::SWARM_BRING_BACK, params).await
    }
}
