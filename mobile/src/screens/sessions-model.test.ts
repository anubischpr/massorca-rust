import { agentSession } from '../state/test-fixtures';
import {
  activeAgeLine,
  kindMark,
  latestSessionId,
  liveSessions,
  resumeDate,
  sessionTitle,
  splitSessions,
} from './sessions-model';

const NOW = 1_000_000_000_000;
const MINUTE = 60_000;

describe('the sessions a sheet lists', () => {
  it('shows the live version of a session the agent watch holds, and the listed one otherwise', () => {
    const listed = [agentSession({ id: 's1', activityState: 'idle' }), agentSession({ id: 's2', activityState: 'working' })];
    const live = [agentSession({ id: 's1', activityState: 'waiting' })];

    expect(liveSessions(listed, live)).toEqual([
      agentSession({ id: 's1', activityState: 'waiting' }),
      agentSession({ id: 's2', activityState: 'working' }),
    ]);
  });

  it('puts a live session that the read did not list first, since it started after the read', () => {
    const listed = [agentSession({ id: 's1' })];
    const live = [agentSession({ id: 's2' })];

    expect(liveSessions(listed, live).map((session) => session.id)).toEqual(['s2', 's1']);
  });

  it('opens the latest session of a workspace: the one with the newest activity', () => {
    const sessions = [
      agentSession({ id: 'old', updatedAtMs: 10n }),
      agentSession({ id: 'newest', updatedAtMs: 30n }),
      agentSession({ id: 'middle', updatedAtMs: 20n }),
    ];

    expect(latestSessionId(sessions)).toBe('newest');
    expect(latestSessionId([])).toBeUndefined();
  });

  it('splits the active sessions from the ended ones, which the Resume section lists', () => {
    const sessions = [
      agentSession({ id: 'running', executionState: 'live' }),
      agentSession({ id: 'unverifiable', executionState: 'unverifiable' }),
      agentSession({ id: 'ended', executionState: 'exited' }),
    ];

    const { active, ended } = splitSessions(sessions);

    expect(active.map((session) => session.id)).toEqual(['running', 'unverifiable']);
    expect(ended.map((session) => session.id)).toEqual(['ended']);
  });
});

describe('the rows of the sheet', () => {
  it('names a session by its title, and as untitled when it has none', () => {
    expect(sessionTitle(agentSession({ id: 's', title: 'build the app' }))).toBe('build the app');
    expect(sessionTitle(agentSession({ id: 's', title: undefined }))).toBe('Untitled session');
  });

  it('says a running session started when, and any other how long ago it was last active', () => {
    const session = agentSession({
      id: 's',
      createdAtMs: BigInt(NOW - 12 * MINUTE),
      updatedAtMs: BigInt(NOW - 3 * 60 * MINUTE),
    });

    expect(activeAgeLine(session, NOW, true)).toBe('started 12 min ago');
    expect(activeAgeLine(session, NOW, false)).toBe('3 h ago');
  });

  it('reads the date of an earlier session in UTC, so the phone zone does not change it', () => {
    expect(resumeDate(agentSession({ id: 's', updatedAtMs: BigInt(Date.UTC(2026, 10, 9, 23, 30)) }))).toBe('9 Nov');
  });

  it('marks an agent kind with its first letter', () => {
    expect(kindMark('claude')).toBe('C');
    expect(kindMark('')).toBe('?');
  });
});
