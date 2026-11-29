import { fireEvent, render, screen } from '@testing-library/react-native';

import {
  CLOSE_SESSIONS,
  LOADING_SESSIONS,
  NEW_SESSION_GATE,
  NO_EARLIER_SESSIONS,
  RESUME_GATE,
  RESUME_SECTION,
  SESSION_UNREACHABLE_LINE,
  SESSIONS_NOT_SUPPORTED_LINE,
  SESSIONS_NOT_SUPPORTED_TITLE,
} from '../copy/sessions';
import { agentSession } from '../state/test-fixtures';
import { SessionsSheet, type SessionsSheetProps } from './sessions-sheet';

// The sheet is a modal with a glyph per row; a cold render on a loaded machine needs more than the default.
jest.setTimeout(60_000);

const NOW = 1_000_000_000_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const HOST = 'home-pc';

/** The workspace's sessions: two active, one open, and one ended on 9 November (UTC). */
const WORKING = agentSession({
  id: 's-1',
  workspaceId: 'ws-1',
  title: 'CSV export for billing',
  activityState: 'working',
  createdAtMs: BigInt(NOW - 12 * MINUTE),
  updatedAtMs: BigInt(NOW),
});
const IDLE = agentSession({
  id: 's-2',
  workspaceId: 'ws-1',
  title: 'Fix rounding in invoices',
  activityState: 'idle',
  createdAtMs: BigInt(NOW - 5 * HOUR),
  updatedAtMs: BigInt(NOW - 3 * HOUR),
});
const ENDED = agentSession({
  id: 'e-1',
  workspaceId: 'ws-1',
  title: 'Invoice search spike',
  executionState: 'exited',
  activityState: 'done',
  createdAtMs: BigInt(Date.UTC(2026, 10, 9, 9)),
  updatedAtMs: BigInt(Date.UTC(2026, 10, 9, 12)),
});

async function renderSheet(overrides: Partial<SessionsSheetProps> = {}) {
  const props: SessionsSheetProps = {
    visible: true,
    host: HOST,
    caption: 'feat/billing-export',
    read: { status: 'ready', sessions: [WORKING, IDLE, ENDED] },
    live: [],
    linkLost: false,
    contactAge: undefined,
    nowMs: NOW,
    selected: 's-1',
    onOpenSession: jest.fn(),
    onRetry: jest.fn(),
    onClose: jest.fn(),
    ...overrides,
  };
  await render(<SessionsSheet {...props} />);
  return props;
}

describe('the Sessions sheet of a workspace', () => {
  it('has its title and the branch as caption, and lists each active session with its state and age', async () => {
    await renderSheet();

    expect(screen.getByRole('header', { name: 'Sessions' })).toBeTruthy();
    expect(screen.getByText('feat/billing-export')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'CSV export for billing, Working' })).toBeTruthy();
    expect(screen.getByText('started 12 min ago')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Fix rounding in invoices, Idle' })).toBeTruthy();
    expect(screen.getByText('3 h ago')).toBeTruthy();
  });

  it('marks the session the screen shows as selected, which is the row with the accent bar', async () => {
    await renderSheet({ selected: 's-2' });

    expect(screen.getByRole('button', { name: 'Fix rounding in invoices, Idle' }).props.accessibilityState).toEqual(
      expect.objectContaining({ selected: true }),
    );
    expect(screen.getByRole('button', { name: 'CSV export for billing, Working' }).props.accessibilityState).toEqual(
      expect.objectContaining({ selected: false }),
    );
  });

  it('opens another active session when its row is tapped', async () => {
    const { onOpenSession } = await renderSheet();

    await fireEvent.press(screen.getByRole('button', { name: 'Fix rounding in invoices, Idle' }));

    expect(onOpenSession).toHaveBeenCalledWith('s-2');
  });

  it('lists the ended sessions under Resume an earlier session, drawn disabled with the gate line', async () => {
    const { onOpenSession } = await renderSheet();

    expect(screen.getByText(RESUME_SECTION)).toBeTruthy();
    const resume = screen.getByRole('button', { name: 'Invoice search spike, 9 Nov' });
    expect(resume).toBeDisabled();
    await fireEvent.press(resume);
    expect(onOpenSession).not.toHaveBeenCalled();
    expect(screen.getByText(RESUME_GATE)).toBeTruthy();
  });

  it('says there are no earlier sessions when none has ended', async () => {
    await renderSheet({ read: { status: 'ready', sessions: [WORKING, IDLE] } });

    expect(screen.getByText(NO_EARLIER_SESSIONS)).toBeTruthy();
    expect(screen.queryByText(RESUME_GATE)).toBeNull();
  });

  it('pins New session, drawn disabled, and says why', async () => {
    await renderSheet();

    expect(screen.getByRole('button', { name: 'New session' })).toBeDisabled();
    expect(screen.getByText(NEW_SESSION_GATE)).toBeTruthy();
  });

  it('shows no Imported badge, since no session in this build carries an import origin', async () => {
    await renderSheet();

    expect(screen.queryByText('Imported')).toBeNull();
  });

  it('shows that it is loading until the sessions arrive', async () => {
    await renderSheet({ read: { status: 'loading' } });

    expect(screen.getByLabelText(LOADING_SESSIONS)).toBeTruthy();
  });

  it('says a host without agents needs a newer MassOrca', async () => {
    await renderSheet({ read: { status: 'unsupported' } });

    expect(screen.getByText(SESSIONS_NOT_SUPPORTED_TITLE)).toBeTruthy();
    expect(screen.getByText(SESSIONS_NOT_SUPPORTED_LINE)).toBeTruthy();
  });

  it('shows why the list cannot be read, and reads it again on Retry', async () => {
    const { onRetry } = await renderSheet({ read: { status: 'error', message: 'the host refused the list' } });

    expect(screen.getByText('Could not load sessions from home-pc')).toBeTruthy();
    expect(screen.getByText('the host refused the list')).toBeTruthy();
    await fireEvent.press(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it('keeps the last known rows, dimmed and marked with their last known state, when the host cannot be reached', async () => {
    await renderSheet({
      read: { status: 'unreachable' },
      live: [WORKING, IDLE],
      linkLost: true,
      contactAge: 'a moment ago',
    });

    expect(screen.getByRole('button', { name: 'CSV export for billing, Last known: Working, a moment ago' })).toBeTruthy();
    expect(screen.queryByText(SESSION_UNREACHABLE_LINE)).toBeNull();
  });

  it('says the host did not answer when it has no last known sessions', async () => {
    await renderSheet({ read: { status: 'unreachable' }, live: [] });

    expect(screen.getByText(SESSION_UNREACHABLE_LINE)).toBeTruthy();
  });

  it('closes from its close button', async () => {
    const { onClose } = await renderSheet();

    await fireEvent.press(screen.getByRole('button', { name: CLOSE_SESSIONS }));

    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
