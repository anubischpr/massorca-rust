// Copy of the agent sessions: the Sessions sheet of a workspace (M-SE-03), opened from the session pill of one session
// (M-SE-02, read only). The sheet's disabled actions say why they are disabled, as the No Git sheet does.

export const SESSION_TITLE = 'Session';
export const SESSIONS_SHEET_TITLE = 'Sessions';
export const CLOSE_SESSIONS = 'Close sessions';
export const LOADING_SESSIONS = 'Loading sessions';
export const SESSIONS_NOT_SUPPORTED_TITLE = 'Sessions are not on This PC';
export const SESSIONS_NOT_SUPPORTED_LINE = 'Sessions need a newer MassOrca on This PC.';
export const sessionsLoadFailed = (host: string): string => `Could not load sessions from ${host}`;
export const SESSION_UNREACHABLE_LINE = 'The host did not answer. The sessions show again once it does.';
export const UNTITLED_SESSION = 'Untitled session';
export const startedLine = (age: string): string => `started ${age}`;
export const NO_TERMINAL_TITLE = 'No terminal for this session';
export const NO_TERMINAL_LINE = 'This session runs without a terminal, so there is no screen to show.';
export const RESUME_SECTION = 'Resume an earlier session';
export const NO_EARLIER_SESSIONS = 'No earlier sessions';
export const RESUME_GATE = 'Resuming from the phone needs a call this build does not make yet.';
export const NEW_SESSION = 'New session';
export const NEW_SESSION_GATE = 'Starting a session from the phone needs a call this build does not make yet.';
/** The bridge from a session to its workspace's Changes and Terminal views, which this build keeps (not in the spec). */
export const WORKSPACE_BRIDGE = 'Workspace';
export const SESSION_PILL_HINT = 'Switch session';

/** The session pill's name, as the artboard reads it: "Session 2 of 2, feat/billing-export, Working. Switch session". */
export function sessionPillLabel(index: number, count: number, caption: string, word: string | undefined): string {
  const state = word === undefined ? '' : `, ${word}`;
  return `Session ${index} of ${count}, ${caption}${state}. ${SESSION_PILL_HINT}`;
}
