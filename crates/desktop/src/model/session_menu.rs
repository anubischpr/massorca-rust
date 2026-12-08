//! The rows of a session's row menu (A97, D-WS-02), decided from the facts of its row. A row that does not
//! apply is left out, so the menu never offers a row that cannot be chosen.

/// The actions a session row's menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMenuId {
    Stop,
    CopyPath,
    OpenFolder,
    RevealInWorkPanel,
    Rename,
    Archive,
    Unarchive,
    PinWorkspace,
    UnpinWorkspace,
    ArchiveWorkspace,
    UnarchiveWorkspace,
    Delete,
}

/// One row of the menu: an action, or the divider before the destructive group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMenuRow {
    Item(SessionMenuId),
    Divider,
}

/// What the menu needs to know about the session its row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionFacts {
    /// The run has not ended, so there is a run to stop.
    pub running: bool,
    /// The session has a terminal the Work panel can show.
    pub has_terminal: bool,
    /// The session is archived (decision 0163), so its menu offers Unarchive.
    pub archived: bool,
}

/// What the menu is decided from: the session, when the row has one, and where its folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionMenuFacts {
    /// None for a workspace with no session yet, which has a placeholder row.
    pub session: Option<SessionFacts>,
    /// Whether the folder is on This PC. A folder on another host cannot be opened from here.
    pub local: bool,
    /// Whether the service offers `agent-archive/1`, which forgets a session.
    pub delete_offered: bool,
    /// Whether the service offers `agent-archive/1`, which renames a session and archives it (decision 0163).
    pub archive_offered: bool,
    /// Whether the service offers `workspace-pin/1` (decision 0187).
    pub workspace_pin_offered: bool,
    /// Whether the service offers `workspace-archive/1` (decision 0187).
    pub workspace_archive_offered: bool,
    /// Whether the row's workspace is currently pinned (decision 0187).
    pub workspace_pinned: bool,
    /// Whether the row's workspace is currently archived (decision 0187).
    pub workspace_archived: bool,
}

/// The rows of a session's menu for `facts`, top to bottom.
pub fn session_menu(facts: SessionMenuFacts) -> Vec<SessionMenuRow> {
    let session = facts.session;
    let mut rows = Vec::new();
    if session.is_some_and(|session| session.running) {
        rows.push(SessionMenuRow::Item(SessionMenuId::Stop));
    }
    rows.push(SessionMenuRow::Item(SessionMenuId::CopyPath));
    if facts.local {
        rows.push(SessionMenuRow::Item(SessionMenuId::OpenFolder));
    }
    if session.is_some_and(|session| session.has_terminal) {
        rows.push(SessionMenuRow::Item(SessionMenuId::RevealInWorkPanel));
    }
    if let Some(session) = session.filter(|_| facts.archive_offered) {
        rows.push(SessionMenuRow::Item(SessionMenuId::Rename));
        // The service refuses to archive a live run, so Archive waits for the run to end.
        if session.archived {
            rows.push(SessionMenuRow::Item(SessionMenuId::Unarchive));
        } else if !session.running {
            rows.push(SessionMenuRow::Item(SessionMenuId::Archive));
        }
    }
    if facts.workspace_pin_offered {
        rows.push(SessionMenuRow::Item(if facts.workspace_pinned {
            SessionMenuId::UnpinWorkspace
        } else {
            SessionMenuId::PinWorkspace
        }));
    }
    if facts.workspace_archive_offered {
        rows.push(SessionMenuRow::Item(if facts.workspace_archived {
            SessionMenuId::UnarchiveWorkspace
        } else {
            SessionMenuId::ArchiveWorkspace
        }));
    }
    // Active sessions offer Delete too; confirming stops the session before forgetting it.
    if facts.delete_offered && session.is_some() {
        rows.push(SessionMenuRow::Divider);
        rows.push(SessionMenuRow::Item(SessionMenuId::Delete));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::SessionMenuId::{
        Archive, ArchiveWorkspace, CopyPath, Delete, OpenFolder, PinWorkspace, Rename,
        RevealInWorkPanel, Stop, Unarchive, UnarchiveWorkspace, UnpinWorkspace,
    };
    use super::*;

    const RUNNING: Option<SessionFacts> = Some(SessionFacts {
        running: true,
        has_terminal: true,
        archived: false,
    });
    const ENDED: Option<SessionFacts> = Some(SessionFacts {
        running: false,
        has_terminal: false,
        archived: false,
    });
    const ARCHIVED: Option<SessionFacts> = Some(SessionFacts {
        running: false,
        has_terminal: false,
        archived: true,
    });

    fn facts(session: Option<SessionFacts>, local: bool, delete_offered: bool) -> SessionMenuFacts {
        SessionMenuFacts {
            session,
            local,
            delete_offered,
            archive_offered: false,
            workspace_pin_offered: false,
            workspace_archive_offered: false,
            workspace_pinned: false,
            workspace_archived: false,
        }
    }

    /// The facts of a service that offers `agent-archive/1`.
    fn offered(session: Option<SessionFacts>) -> SessionMenuFacts {
        SessionMenuFacts {
            session,
            local: true,
            delete_offered: true,
            archive_offered: true,
            workspace_pin_offered: false,
            workspace_archive_offered: false,
            workspace_pinned: false,
            workspace_archived: false,
        }
    }

    fn item(id: SessionMenuId) -> SessionMenuRow {
        SessionMenuRow::Item(id)
    }

    #[test]
    fn a_running_session_on_this_pc_offers_stop_copy_open_and_reveal() {
        assert_eq!(
            session_menu(facts(RUNNING, true, false)),
            [
                item(Stop),
                item(CopyPath),
                item(OpenFolder),
                item(RevealInWorkPanel),
            ]
        );
    }

    #[test]
    fn an_ended_session_has_no_stop_and_no_terminal_to_reveal() {
        assert_eq!(
            session_menu(facts(ENDED, true, false)),
            [item(CopyPath), item(OpenFolder)]
        );
    }

    #[test]
    fn a_session_on_another_host_cannot_open_its_folder_here() {
        assert_eq!(
            session_menu(facts(RUNNING, false, false)),
            [item(Stop), item(CopyPath), item(RevealInWorkPanel)]
        );
    }

    #[test]
    fn a_placeholder_row_offers_only_the_folder_rows() {
        assert_eq!(
            session_menu(facts(None, true, false)),
            [item(CopyPath), item(OpenFolder)]
        );
        assert_eq!(session_menu(facts(None, false, false)), [item(CopyPath)]);
    }

    #[test]
    fn an_ended_session_offers_delete_after_a_divider_when_the_service_offers_it() {
        assert_eq!(
            session_menu(facts(ENDED, true, true)),
            [
                item(CopyPath),
                item(OpenFolder),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }

    #[test]
    fn a_running_session_offers_delete_after_a_divider_when_the_service_offers_it() {
        assert_eq!(
            session_menu(facts(RUNNING, true, true)),
            [
                item(Stop),
                item(CopyPath),
                item(OpenFolder),
                item(RevealInWorkPanel),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }

    #[test]
    fn delete_needs_the_capability_and_a_session() {
        assert!(!session_menu(facts(ENDED, true, false)).contains(&item(Delete)));
        assert!(!session_menu(facts(None, true, true)).contains(&item(Delete)));
    }

    #[test]
    fn an_ended_session_offers_rename_and_archive_before_the_delete_divider() {
        assert_eq!(
            session_menu(offered(ENDED)),
            [
                item(CopyPath),
                item(OpenFolder),
                item(Rename),
                item(Archive),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }

    #[test]
    fn a_running_session_renames_and_deletes_but_does_not_archive_until_its_run_ends() {
        assert_eq!(
            session_menu(offered(RUNNING)),
            [
                item(Stop),
                item(CopyPath),
                item(OpenFolder),
                item(RevealInWorkPanel),
                item(Rename),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }

    #[test]
    fn an_archived_session_offers_unarchive_in_place_of_archive() {
        assert_eq!(
            session_menu(offered(ARCHIVED)),
            [
                item(CopyPath),
                item(OpenFolder),
                item(Rename),
                item(Unarchive),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }

    #[test]
    fn rename_and_archive_need_the_capability_and_a_session() {
        let without = facts(ENDED, true, true);
        assert!(!session_menu(without).contains(&item(Rename)));
        assert!(!session_menu(without).contains(&item(Archive)));
        assert!(!session_menu(offered(None)).contains(&item(Rename)));
    }

    #[test]
    fn a_session_on_a_paired_host_offers_stop_and_copy_path_only() {
        // A remote row's facts: never This PC's folder or terminal, and no Delete while the run may still be live.
        let running = SessionMenuFacts {
            session: Some(SessionFacts {
                running: true,
                has_terminal: false,
                archived: false,
            }),
            local: false,
            delete_offered: false,
            archive_offered: false,
            workspace_pin_offered: false,
            workspace_archive_offered: false,
            workspace_pinned: false,
            workspace_archived: false,
        };
        assert_eq!(session_menu(running), vec![item(Stop), item(CopyPath)]);
        let ended = SessionMenuFacts {
            session: Some(SessionFacts {
                running: false,
                has_terminal: false,
                archived: false,
            }),
            local: false,
            delete_offered: false,
            archive_offered: false,
            workspace_pin_offered: false,
            workspace_archive_offered: false,
            workspace_pinned: false,
            workspace_archived: false,
        };
        assert_eq!(session_menu(ended), vec![item(CopyPath)]);
    }

    #[test]
    fn workspace_pin_and_archive_actions_respect_capabilities_and_state() {
        let placeholder_offered = SessionMenuFacts {
            workspace_pin_offered: true,
            workspace_archive_offered: true,
            ..facts(None, true, false)
        };
        assert_eq!(
            session_menu(placeholder_offered),
            [
                item(CopyPath),
                item(OpenFolder),
                item(PinWorkspace),
                item(ArchiveWorkspace),
            ]
        );

        let pinned_and_archived = SessionMenuFacts {
            workspace_pin_offered: true,
            workspace_archive_offered: true,
            workspace_pinned: true,
            workspace_archived: true,
            ..offered(ENDED)
        };
        assert_eq!(
            session_menu(pinned_and_archived),
            [
                item(CopyPath),
                item(OpenFolder),
                item(Rename),
                item(Archive),
                item(UnpinWorkspace),
                item(UnarchiveWorkspace),
                SessionMenuRow::Divider,
                item(Delete),
            ]
        );
    }
}
