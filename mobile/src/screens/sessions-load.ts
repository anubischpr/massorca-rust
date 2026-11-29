import { FfiException, type AgentSessionSummary, type Host } from '../binding/types';

/** The capability that offers the agent methods (`agents/1`); a host without it has no sessions to read. */
export const AGENTS_CAPABILITY = 'agents/1';

/** Why a read did not give sessions: the host lacks agents, cannot be reached, or failed with a message. */
export type LoadFailure =
  | { readonly status: 'unsupported' }
  | { readonly status: 'unreachable' }
  | { readonly status: 'error'; readonly message: string };

export type SessionsLoad = { readonly status: 'ready'; readonly sessions: readonly AgentSessionSummary[] } | LoadFailure;

export type SessionLoad = { readonly status: 'ready'; readonly session: AgentSessionSummary } | LoadFailure;

/**
 * The sessions of one workspace, newest first. A host that does not offer agents is answered without a call, so an old
 * host is never sent a method it cannot read.
 */
export async function loadSessions(host: Host, workspace: string): Promise<SessionsLoad> {
  if (!host.protocol().capabilities.includes(AGENTS_CAPABILITY)) return { status: 'unsupported' };
  try {
    return { status: 'ready', sessions: await host.agentSessions(workspace) };
  } catch (error) {
    return failureOf(error);
  }
}

/** One session by its id, with its verdict, activity and terminal. */
export async function loadSession(host: Host, session: string): Promise<SessionLoad> {
  if (!host.protocol().capabilities.includes(AGENTS_CAPABILITY)) return { status: 'unsupported' };
  try {
    return { status: 'ready', session: await host.agentSession(session) };
  } catch (error) {
    return failureOf(error);
  }
}

function failureOf(error: unknown): LoadFailure {
  if (error instanceof FfiException) {
    if (error.error.tag === 'CapabilityMissing') return { status: 'unsupported' };
    if (error.error.tag === 'Unreachable') return { status: 'unreachable' };
    return { status: 'error', message: error.error.message };
  }
  return { status: 'error', message: error instanceof Error ? error.message : String(error) };
}
