import { fireEvent, render, screen } from '@testing-library/react-native';

import { BindingProvider } from '../binding/binding-context';
import { FakeMassOrca } from '../binding/fake';
import { NO_TERMINAL_LINE, NO_TERMINAL_TITLE } from '../copy/sessions';
import { HostStoreProvider } from '../state/host-store-context';
import { agentSession, hostSummary } from '../state/test-fixtures';
import { webViews } from '../terminal/test-webview';
import { SessionScreen } from './session-screen';

// A terminal page and its pill render together on a loaded machine; a cold run needs more than the default.
jest.setTimeout(60_000);

const AGENTS = { protocol: 16, serverName: 'home', serverVersion: '0.9.4', capabilities: ['agents/1'] };
const NOW = Date.now();
const WORKING = agentSession({
  id: 's-1',
  workspaceId: 'ws-1',
  title: 'CSV export for billing',
  activityState: 'working',
  terminalId: 't-1',
  createdAtMs: BigInt(NOW - 12 * 60_000),
  updatedAtMs: BigInt(NOW),
});
const IDLE = agentSession({
  id: 's-2',
  workspaceId: 'ws-1',
  title: 'Fix rounding in invoices',
  activityState: 'idle',
  terminalId: 't-2',
  createdAtMs: BigInt(NOW - 5 * 3_600_000),
  updatedAtMs: BigInt(NOW - 3 * 3_600_000),
});

async function renderSession(fake: FakeMassOrca, overrides: { session?: string; onOpenWorkspace?: () => void } = {}) {
  const onOpenWorkspace = overrides.onOpenWorkspace ?? jest.fn();
  await render(
    <BindingProvider binding={fake}>
      <HostStoreProvider binding={fake}>
        <SessionScreen
          host="home-pc"
          session={overrides.session ?? 's-1'}
          workspace="ws-1"
          caption="feat/billing-export"
          onOpenDetails={jest.fn()}
          onOpenWorkspace={onOpenWorkspace}
        />
      </HostStoreProvider>
    </BindingProvider>,
  );
  return { onOpenWorkspace };
}

describe('a session, read only', () => {
  it('shows its state, its branch and its title in the pill, with its place among the sessions of the workspace', async () => {
    await renderSession(new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS, agentSessions: [WORKING, IDLE] }));

    expect(await screen.findByRole('button', { name: 'Session 1 of 2, feat/billing-export, Working. Switch session' })).toBeTruthy();
    expect(screen.getByText('CSV export for billing')).toBeTruthy();
    expect(screen.getByText('2')).toBeTruthy();
  });

  it('opens the Sessions sheet from the pill, with the branch as its caption', async () => {
    await renderSession(new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS, agentSessions: [WORKING, IDLE] }));

    fireEvent.press(await screen.findByTestId('session-pill'));

    expect(await screen.findByRole('header', { name: 'Sessions' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Fix rounding in invoices, Idle' })).toBeTruthy();
  });

  it('shows its terminal read only: the screen is there and no input is offered', async () => {
    await renderSession(new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS, agentSessions: [WORKING] }));

    await screen.findByTestId('session-pill');
    expect(webViews.length).toBeGreaterThan(0);
    expect(screen.queryByTestId('terminal-input')).toBeNull();
  });

  it('shows another session of the workspace when the sheet names it, and the pill follows', async () => {
    await renderSession(new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS, agentSessions: [WORKING, IDLE] }));

    fireEvent.press(await screen.findByTestId('session-pill'));
    fireEvent.press(await screen.findByRole('button', { name: 'Fix rounding in invoices, Idle' }));

    expect(await screen.findByRole('button', { name: 'Session 2 of 2, feat/billing-export, Idle. Switch session' })).toBeTruthy();
  });

  it('says a session with no terminal has none to show', async () => {
    await renderSession(
      new FakeMassOrca({
        hosts: [hostSummary()],
        protocol: AGENTS,
        agentSessions: [agentSession({ id: 's-1', workspaceId: 'ws-1', terminalId: undefined })],
      }),
    );

    expect(await screen.findByText(NO_TERMINAL_TITLE)).toBeTruthy();
    expect(screen.getByText(NO_TERMINAL_LINE)).toBeTruthy();
  });

  it('links to the workspace itself, which keeps its Changes and Terminal views', async () => {
    const { onOpenWorkspace } = await renderSession(
      new FakeMassOrca({ hosts: [hostSummary()], protocol: AGENTS, agentSessions: [WORKING] }),
    );

    fireEvent.press(await screen.findByRole('button', { name: 'Workspace' }));

    expect(onOpenWorkspace).toHaveBeenCalledTimes(1);
  });
});
