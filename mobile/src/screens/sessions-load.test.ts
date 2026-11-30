import { FakeMassOrca } from '../binding/fake';
import { agentSession, hostSummary } from '../state/test-fixtures';
import { loadSession, loadSessions } from './sessions-load';

const AGENTS = { protocol: 16, serverName: 'home', serverVersion: '0.9.4', capabilities: ['agents/1'] };

async function hostOf(fake: FakeMassOrca) {
  return fake.connect('home-pc');
}

describe('loading the agent sessions of a host', () => {
  it('reads the sessions of the workspace it is asked for', async () => {
    const fake = new FakeMassOrca({
      hosts: [hostSummary()],
      protocol: AGENTS,
      agentSessions: [agentSession({ id: 's1', workspaceId: 'ws-1' }), agentSession({ id: 's2', workspaceId: 'ws-2' })],
    });

    const load = await loadSessions(await hostOf(fake), 'ws-1');

    expect(load).toEqual({ status: 'ready', sessions: [agentSession({ id: 's1', workspaceId: 'ws-1' })] });
    expect(fake.calls).toContain('agentSessions');
  });

  it('asks a host that does not offer agents nothing, and says it needs a newer MassOrca', async () => {
    const fake = new FakeMassOrca({
      hosts: [hostSummary()],
      protocol: { ...AGENTS, capabilities: [] },
      agentSessions: [agentSession({ id: 's1', workspaceId: 'ws-1' })],
    });

    expect(await loadSessions(await hostOf(fake), 'ws-1')).toEqual({ status: 'unsupported' });
    expect(fake.calls).not.toContain('agentSessions');
  });

  it('reports an unreachable host, so its last known list can be shown as such', async () => {
    const fake = new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS });
    fake.failNext('agentSessions', 'unreachable', "home-pc can't be reached.");

    expect(await loadSessions(await hostOf(fake), 'ws-1')).toEqual({ status: 'unreachable' });
  });

  it('treats a host that refuses the capability as one that needs a newer MassOrca', async () => {
    const fake = new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS });
    fake.failNext('agentSessions', 'capability_missing', 'home-pc needs a newer MassOrca to show agent sessions.');

    expect(await loadSessions(await hostOf(fake), 'ws-1')).toEqual({ status: 'unsupported' });
  });

  it('shows the message of any other failure', async () => {
    const fake = new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS });
    fake.failNext('agentSessions', 'workspace.not_found', 'no such workspace');

    expect(await loadSessions(await hostOf(fake), 'ws-1')).toEqual({ status: 'error', message: 'no such workspace' });
  });

  it('reads one session by its id, with the terminal it runs in', async () => {
    const fake = new FakeMassOrca({
      hosts: [hostSummary()],
      protocol: AGENTS,
      agentSessions: [agentSession({ id: 's1', workspaceId: 'ws-1', terminalId: 't-1' })],
    });

    expect(await loadSession(await hostOf(fake), 's1')).toEqual({
      status: 'ready',
      session: agentSession({ id: 's1', workspaceId: 'ws-1', terminalId: 't-1' }),
    });
  });

  it('asks nothing of a host without agents when it reads one session', async () => {
    const fake = new FakeMassOrca({ hosts: [hostSummary()], protocol: { ...AGENTS, capabilities: [] } });

    expect(await loadSession(await hostOf(fake), 's1')).toEqual({ status: 'unsupported' });
    expect(fake.calls).not.toContain('agentSession');
  });
});
