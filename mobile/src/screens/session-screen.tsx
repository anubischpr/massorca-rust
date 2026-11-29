// One agent session, read only (screen spec M-SE-02). The floating session pill shows the session's status and opens the
// Sessions sheet (M-SE-03); the session's terminal shows below it, with no typed input. The workspace link keeps the
// workspace's Changes and Terminal views one tap away, since this build has no overflow sheet for them.

import { useEffect, useState, type ReactNode } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';

import { GLYPH_COLOR, type GlyphState } from '../components/agent-status-glyph';
import { LoadingRows } from '../components/loading-rows';
import { StatePage } from '../components/state-page';
import { RETRY } from '../copy/connection';
import {
  LOADING_SESSIONS,
  NO_TERMINAL_LINE,
  NO_TERMINAL_TITLE,
  SESSION_UNREACHABLE_LINE,
  SESSIONS_NOT_SUPPORTED_LINE,
  SESSIONS_NOT_SUPPORTED_TITLE,
  sessionPillLabel,
  sessionsLoadFailed,
  WORKSPACE_BRIDGE,
} from '../copy/sessions';
import { sessionDisplay } from '../state/agent-display';
import { useHostRecord, useHostStore } from '../state/host-store-context';
import { formatAge } from '../state/relative-age';
import { useNow } from '../state/use-now';
import { usePalette } from '../theme/palette';
import { radiusTokens, spacingTokens, typeTokens } from '../theme/tokens.generated';
import { glyphViewOf } from './agent-display-view';
import { liveSessions, sessionTitle } from './sessions-model';
import { loadSession, loadSessions, type SessionLoad } from './sessions-load';
import { KindMark, SessionsSheet, type SheetRead } from './sessions-sheet';
import { TerminalScreen } from './terminal-screen';

export interface SessionScreenProps {
  readonly host: string;
  /** The session to open first: the workspace's latest one, when the workspace list opened it. */
  readonly session: string;
  readonly workspace: string;
  /** The branch of the workspace, or its name when it has none: the pill's caption and the sheet's. */
  readonly caption: string;
  readonly onOpenDetails: () => void;
  readonly onOpenWorkspace: () => void;
}

type ReadState = { readonly status: 'loading' } | SessionLoad;

export function SessionScreen({ host, session, workspace, caption, onOpenDetails, onOpenWorkspace }: SessionScreenProps) {
  const store = useHostStore();
  const palette = usePalette();
  const record = useHostRecord(host);
  const now = useNow(1_000);
  const [selected, setSelected] = useState(session);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [read, setRead] = useState<ReadState>({ status: 'loading' });
  const [list, setList] = useState<SheetRead>({ status: 'loading' });
  const [attempt, setAttempt] = useState(0);
  const connection = record?.connection;
  const connected = connection?.status === 'connected' ? connection.host : undefined;
  const agents = record?.agents;
  const restoredAtMs = agents?.restoredAtMs;
  const linkLost = agents?.link.tag === 'Unverifiable';
  const live = (agents?.sessions ?? []).filter((candidate) => candidate.workspaceId === workspace);
  const liveSelected = agents?.sessions.find((candidate) => candidate.id === selected);

  useEffect(() => {
    store.ensure(host);
  }, [host, store]);

  // The session on show is read on open, when the host connects, on Retry, and when the link comes back.
  useEffect(() => {
    if (connected === undefined) return undefined;
    let current = true;
    setRead({ status: 'loading' });
    loadSession(connected, selected).then((next) => {
      if (current) setRead(next);
    });
    return () => {
      current = false;
    };
  }, [connected, selected, attempt, restoredAtMs]);

  // The workspace's sessions, for the sheet and for the pill's count.
  useEffect(() => {
    if (connected === undefined) return undefined;
    let current = true;
    setList({ status: 'loading' });
    loadSessions(connected, workspace).then((next) => {
      if (current) setList(next);
    });
    return () => {
      current = false;
    };
  }, [connected, workspace, attempt, restoredAtMs]);

  const summary = liveSelected ?? (read.status === 'ready' ? read.session : undefined);
  const dimmed = linkLost || read.status === 'unreachable';
  const contactAge = agents?.lastContactMs === undefined ? undefined : formatAge(now - agents.lastContactMs);
  const view = summary === undefined ? undefined : glyphViewOf(sessionDisplay(summary, dimmed), contactAge);
  const sessions = list.status === 'ready' ? liveSessions(list.sessions, live) : live;
  const index = Math.max(1, sessions.findIndex((candidate) => candidate.id === selected) + 1);
  const count = Math.max(1, sessions.length);

  let body: ReactNode;
  if (connection === undefined || connection.status === 'connecting') {
    body = <LoadingRows label={LOADING_SESSIONS} />;
  } else if (connection.status === 'failed') {
    body = (
      <StatePage
        title={sessionsLoadFailed(host)}
        detail={connection.error.message}
        actions={[{ label: RETRY, onPress: () => store.retry(host), variant: 'primary' }]}
      />
    );
  } else if (summary === undefined) {
    body = unreadBody();
  } else if (summary.terminalId === undefined) {
    body = <StatePage title={NO_TERMINAL_TITLE} line={NO_TERMINAL_LINE} />;
  } else {
    body = <TerminalScreen host={host} terminal={summary.terminalId} viewOnly onOpenDetails={onOpenDetails} />;
  }

  return (
    <View style={[styles.screen, { backgroundColor: palette['surface.canvas'] }]}>
      <View style={styles.bar}>
        <Pressable accessibilityRole="button" accessibilityLabel={WORKSPACE_BRIDGE} onPress={onOpenWorkspace} style={styles.bridge}>
          <Text style={[styles.bridgeText, { color: palette['accent.fg'] }]}>{WORKSPACE_BRIDGE}</Text>
        </Pressable>
      </View>
      {summary !== undefined && (
        <Pressable
          testID="session-pill"
          accessibilityRole="button"
          accessibilityLabel={sessionPillLabel(index, count, caption, view?.word)}
          onPress={() => setSheetOpen(true)}
          style={[styles.pill, { backgroundColor: palette['surface.raised'], borderColor: palette['border.default'] }]}
        >
          <StatusDot glyph={view?.glyph} />
          <KindMark kind={summary.kind} />
          <Text numberOfLines={1} style={[styles.caption, { color: palette['text.tertiary'] }]}>
            {caption}
          </Text>
          <Text numberOfLines={1} style={[styles.name, { color: palette['text.primary'] }]}>
            {sessionTitle(summary)}
          </Text>
          <Text style={[styles.chevron, { color: palette['text.tertiary'] }]}>{'⌄'}</Text>
          <View style={[styles.count, { backgroundColor: palette['surface.sunken'] }]}>
            <Text style={[styles.countText, { color: palette['text.secondary'] }]}>{count}</Text>
          </View>
        </Pressable>
      )}
      <View style={styles.body}>{body}</View>
      <SessionsSheet
        visible={sheetOpen}
        host={host}
        caption={caption}
        read={list}
        live={live}
        linkLost={dimmed}
        contactAge={contactAge}
        nowMs={now}
        selected={selected}
        onOpenSession={(next) => {
          setSelected(next);
          setSheetOpen(false);
        }}
        onRetry={() => setAttempt((previous) => previous + 1)}
        onClose={() => setSheetOpen(false)}
      />
    </View>
  );

  /** What stands in for the session while it is not read: loading, or why the read failed. */
  function unreadBody(): ReactNode {
    if (read.status === 'unsupported') {
      return <StatePage title={SESSIONS_NOT_SUPPORTED_TITLE} line={SESSIONS_NOT_SUPPORTED_LINE} />;
    }
    if (read.status === 'unreachable') {
      return (
        <StatePage
          title={sessionsLoadFailed(host)}
          line={SESSION_UNREACHABLE_LINE}
          actions={[{ label: RETRY, onPress: () => setAttempt((previous) => previous + 1), variant: 'primary' }]}
        />
      );
    }
    if (read.status === 'error') {
      return (
        <StatePage
          title={sessionsLoadFailed(host)}
          detail={read.message}
          actions={[{ label: RETRY, onPress: () => setAttempt((previous) => previous + 1), variant: 'primary' }]}
        />
      );
    }
    return <LoadingRows label={LOADING_SESSIONS} />;
  }
}

/** The status dot of the pill, in the state's colour; grey until the session reports a state. */
function StatusDot({ glyph }: { readonly glyph: GlyphState | undefined }) {
  const palette = usePalette();
  const colour = glyph === undefined ? palette['text.tertiary'] : palette[GLYPH_COLOR[glyph]];
  return <View style={[styles.dot, { backgroundColor: colour }]} />;
}

const styles = StyleSheet.create({
  screen: {
    flex: 1,
  },
  bar: {
    flexDirection: 'row',
    justifyContent: 'flex-end',
    paddingHorizontal: spacingTokens['space.4'],
    paddingTop: spacingTokens['space.2'],
  },
  bridge: {
    minHeight: 48,
    justifyContent: 'center',
  },
  bridgeText: {
    fontSize: typeTokens['a-label'].size,
    lineHeight: typeTokens['a-label'].lineHeight,
    fontWeight: '600',
  },
  pill: {
    minHeight: 40,
    alignSelf: 'flex-start',
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacingTokens['space.2'],
    marginHorizontal: spacingTokens['space.4'],
    marginBottom: spacingTokens['space.2'],
    paddingLeft: spacingTokens['space.3'],
    paddingRight: spacingTokens['space.2'],
    borderWidth: 1,
    borderRadius: radiusTokens['radius.full'],
  },
  dot: {
    width: 8,
    height: 8,
    borderRadius: radiusTokens['radius.full'],
  },
  caption: {
    fontSize: typeTokens['a-caption'].size,
    lineHeight: typeTokens['a-caption'].lineHeight,
    maxWidth: 140,
  },
  name: {
    fontSize: typeTokens['a-label'].size,
    lineHeight: typeTokens['a-label'].lineHeight,
    fontWeight: '600',
    flexShrink: 1,
  },
  chevron: {
    fontSize: typeTokens['a-label'].size,
    lineHeight: typeTokens['a-label'].lineHeight,
  },
  count: {
    minWidth: 28,
    height: 28,
    borderRadius: radiusTokens['radius.full'],
    alignItems: 'center',
    justifyContent: 'center',
    paddingHorizontal: spacingTokens['space.1'],
  },
  countText: {
    fontSize: typeTokens['a-caption'].size,
    lineHeight: typeTokens['a-caption'].lineHeight,
    fontWeight: '600',
  },
  body: {
    flex: 1,
  },
});
