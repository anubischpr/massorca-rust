import type { AgentSessionSummary } from '../binding/types';
import { startedLine, UNTITLED_SESSION } from '../copy/sessions';
import { formatAge } from '../state/relative-age';

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/**
 * The listed sessions, each replaced by the live version the agent watch holds for it. A session that is live but was not
 * in the read yet comes first: it started after the read.
 */
export function liveSessions(
  listed: readonly AgentSessionSummary[],
  live: readonly AgentSessionSummary[],
): readonly AgentSessionSummary[] {
  const newer = live.filter((candidate) => !listed.some((session) => session.id === candidate.id));
  const current = listed.map((session) => live.find((candidate) => candidate.id === session.id) ?? session);
  return [...newer, ...current];
}

/** The session the workspace's row opens: the one with the newest activity (screen 6.1, "the latest session"). */
export function latestSessionId(sessions: readonly AgentSessionSummary[]): string | undefined {
  let latest: AgentSessionSummary | undefined;
  for (const session of sessions) {
    if (latest === undefined || session.updatedAtMs > latest.updatedAtMs) latest = session;
  }
  return latest?.id;
}

/** The sessions the sheet lists as active, and the ended ones that its Resume section lists as earlier sessions. */
export function splitSessions(sessions: readonly AgentSessionSummary[]): {
  readonly active: readonly AgentSessionSummary[];
  readonly ended: readonly AgentSessionSummary[];
} {
  return {
    active: sessions.filter((session) => session.executionState !== 'exited'),
    ended: sessions.filter((session) => session.executionState === 'exited'),
  };
}

/** The name a session shows: its title, or "Untitled session" for one that has none. */
export function sessionTitle(session: AgentSessionSummary): string {
  const title = session.title?.trim();
  return title === undefined || title === '' ? UNTITLED_SESSION : title;
}

/**
 * The second line of an active row, as the artboard draws it: a running session says when it started; any other says how
 * long ago it was last active ("3 h ago").
 */
export function activeAgeLine(session: AgentSessionSummary, nowMs: number, running: boolean): string {
  if (running) return startedLine(formatAge(nowMs - Number(session.createdAtMs)));
  return formatAge(nowMs - Number(session.updatedAtMs));
}

/** An ended session's date in the Resume section: "9 Nov", read in UTC so the text does not depend on the phone's zone. */
export function resumeDate(session: AgentSessionSummary): string {
  const at = new Date(Number(session.updatedAtMs));
  return `${at.getUTCDate()} ${MONTHS[at.getUTCMonth()]}`;
}

/** The mark an agent kind shows until the phone carries the vendor marks: the kind's first letter. */
export function kindMark(kind: string): string {
  return kind.trim().charAt(0).toUpperCase() || '?';
}
