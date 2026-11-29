export type PairMode = 'scan' | 'paste';

/** The compact navigation stack (M-SH-01, compact form). Each screen names the parameters it needs. */
export type RootStackParamList = {
  Home: undefined;
  Connect: { readonly mode?: PairMode } | undefined;
  ConfirmPairing: { readonly offer: string };
  ProtocolGate: { readonly host: string };
  Workspaces: { readonly host: string };
  /** The routines of the host's teams (AUTO-28), reached from the host's Projects screen. */
  Routines: { readonly host: string };
  /** `workspace` is the workspace the terminal belongs to, for its agent state. */
  Terminal: { readonly host: string; readonly terminal: string; readonly workspace?: string };
  /** One workspace's views: its source control (read only) and its terminals. `noGit` is a plain folder, which has no status. */
  Workspace: { readonly host: string; readonly workspace: string; readonly noGit: boolean };
  /**
   * The latest session of a workspace that has one (M-SE-02, the screen a workspace row opens for it): its pill opens the
   * Sessions sheet. `caption` is the branch, or the name; `noGit` is passed on to the workspace's own screen.
   */
  Session: { readonly host: string; readonly session: string; readonly workspace: string; readonly caption: string; readonly noGit: boolean };
  ConnectionLog: { readonly host: string };
};
