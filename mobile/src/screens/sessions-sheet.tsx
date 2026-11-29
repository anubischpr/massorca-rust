// The Sessions sheet of a workspace (screen spec M-SE-03, artboard an-session-more.dc.html), opened from the session pill of
// one session (M-SE-02). Each active session is a row, and the one open has the accent bar. The ended sessions are listed
// under "Resume an earlier session"; their rows, and the pinned New session, are drawn disabled, each with the gate line
// that says why. Losing the link keeps the last known rows, dimmed and marked with their last known state and age.

import type { ReactNode } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';

import type { AgentSessionSummary } from '../binding/types';
import { ActionButton } from '../components/action-button';
import { AgentStatusGlyph } from '../components/agent-status-glyph';
import { BottomSheet } from '../components/bottom-sheet';
import { GLYPH_SIZE } from '../components/dimensions';
import { LoadingRows } from '../components/loading-rows';
import { Overline } from '../components/overline';
import { RETRY } from '../copy/connection';
import {
  CLOSE_SESSIONS,
  LOADING_SESSIONS,
  NEW_SESSION,
  NEW_SESSION_GATE,
  NO_EARLIER_SESSIONS,
  RESUME_GATE,
  RESUME_SECTION,
  SESSION_UNREACHABLE_LINE,
  SESSIONS_NOT_SUPPORTED_LINE,
  SESSIONS_NOT_SUPPORTED_TITLE,
  SESSIONS_SHEET_TITLE,
  sessionsLoadFailed,
} from '../copy/sessions';
import { sessionDisplay } from '../state/agent-display';
import { usePalette } from '../theme/palette';
import { radiusTokens, spacingTokens, typeTokens } from '../theme/tokens.generated';
import { glyphViewOf, type GlyphView } from './agent-display-view';
import type { SessionsLoad } from './sessions-load';
import { activeAgeLine, kindMark, liveSessions, resumeDate, sessionTitle, splitSessions } from './sessions-model';

/** What the sheet's read is doing: loading, or the outcome of the read of the workspace's sessions. */
export type SheetRead = { readonly status: 'loading' } | SessionsLoad;

export interface SessionsSheetProps {
  readonly visible: boolean;
  readonly host: string;
  /** The line under the title: the branch of the workspace, or its name when it has no branch. */
  readonly caption: string;
  readonly read: SheetRead;
  /** The sessions the agent watch holds for the workspace: they keep the rows live, and are the last known rows when lost. */
  readonly live: readonly AgentSessionSummary[];
  /** Whether the link to the host is lost right now; the rows then show their last known state. */
  readonly linkLost: boolean;
  /** The age of the last contact with the host, for the last known state; absent before any contact. */
  readonly contactAge: string | undefined;
  readonly nowMs: number;
  /** The session the screen shows; its row carries the accent bar. */
  readonly selected: string;
  readonly onOpenSession: (session: string) => void;
  readonly onRetry: () => void;
  readonly onClose: () => void;
}

export function SessionsSheet({
  visible,
  host,
  caption,
  read,
  live,
  linkLost,
  contactAge,
  nowMs,
  selected,
  onOpenSession,
  onRetry,
  onClose,
}: SessionsSheetProps) {
  const dimmed = linkLost || read.status === 'unreachable';
  return (
    <BottomSheet
      visible={visible}
      title={SESSIONS_SHEET_TITLE}
      caption={caption}
      closeLabel={CLOSE_SESSIONS}
      onClose={onClose}
      footer={<ActionButton label={NEW_SESSION} variant="primary" disabled onPress={() => undefined} testID="new-session" />}
    >
      {sheetBody()}
    </BottomSheet>
  );

  function sheetBody(): ReactNode {
    if (read.status === 'loading') return <LoadingRows label={LOADING_SESSIONS} />;
    if (read.status === 'unsupported') {
      return <Notice title={SESSIONS_NOT_SUPPORTED_TITLE} line={SESSIONS_NOT_SUPPORTED_LINE} />;
    }
    if (read.status === 'error') {
      return <Notice title={sessionsLoadFailed(host)} line={read.message} action={{ label: RETRY, onPress: onRetry }} />;
    }
    const sessions = read.status === 'ready' ? liveSessions(read.sessions, live) : live;
    if (read.status === 'unreachable' && sessions.length === 0) {
      return <Notice title={sessionsLoadFailed(host)} line={SESSION_UNREACHABLE_LINE} action={{ label: RETRY, onPress: onRetry }} />;
    }
    const { active, ended } = splitSessions(sessions);
    return (
      <>
        {active.map((session) => {
          const view = glyphViewOf(sessionDisplay(session, dimmed), contactAge);
          return (
            <ActiveRow
              key={session.id}
              session={session}
              view={view}
              age={activeAgeLine(session, nowMs, view?.glyph === 'running')}
              dimmed={dimmed}
              selected={session.id === selected}
              onOpen={() => onOpenSession(session.id)}
            />
          );
        })}
        <Overline>{RESUME_SECTION}</Overline>
        {ended.length === 0 ? <Caption text={NO_EARLIER_SESSIONS} /> : ended.map((session) => <EndedRow key={session.id} session={session} />)}
        {ended.length > 0 && <Caption text={RESUME_GATE} />}
        <Caption text={NEW_SESSION_GATE} />
      </>
    );
  }
}

function ActiveRow({
  session,
  view,
  age,
  dimmed,
  selected,
  onOpen,
}: {
  readonly session: AgentSessionSummary;
  readonly view: GlyphView | undefined;
  readonly age: string;
  readonly dimmed: boolean;
  readonly selected: boolean;
  readonly onOpen: () => void;
}) {
  const palette = usePalette();
  const title = sessionTitle(session);
  const accentStyle = { backgroundColor: selected ? palette['accent.default'] : 'transparent' };
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={view === undefined ? title : `${title}, ${view.word}`}
      accessibilityState={{ selected }}
      onPress={onOpen}
      style={[styles.row, dimmed && styles.dimmed]}
    >
      <View style={[styles.accent, accentStyle]} />
      {view !== undefined && <AgentStatusGlyph state={view.glyph} word={view.word} size={GLYPH_SIZE.medium} />}
      <KindMark kind={session.kind} />
      <View style={styles.names}>
        <Text numberOfLines={1} style={[styles.title, { color: palette['text.primary'] }]}>
          {title}
        </Text>
        <Text numberOfLines={1} style={[styles.caption, { color: palette['text.tertiary'] }]}>
          {age}
        </Text>
      </View>
    </Pressable>
  );
}

/** An earlier session under "Resume an earlier session": drawn with its date, and disabled until the phone can resume it. */
function EndedRow({ session }: { readonly session: AgentSessionSummary }) {
  const palette = usePalette();
  const title = sessionTitle(session);
  const date = resumeDate(session);
  return (
    <Pressable disabled accessibilityRole="button" accessibilityLabel={`${title}, ${date}`} style={styles.row}>
      <KindMark kind={session.kind} />
      <View style={styles.names}>
        <Text numberOfLines={1} style={[styles.title, { color: palette['text.tertiary'] }]}>
          {title}
        </Text>
        <Text numberOfLines={1} style={[styles.caption, { color: palette['text.tertiary'] }]}>
          {date}
        </Text>
      </View>
    </Pressable>
  );
}

/** The agent kind's mark, 20 dp: the kind's first letter until the phone carries the vendor marks. */
export function KindMark({ kind }: { readonly kind: string }) {
  const palette = usePalette();
  return (
    <View style={[styles.mark, { borderColor: palette['border.default'] }]}>
      <Text style={[styles.markText, { color: palette['text.secondary'] }]}>{kindMark(kind)}</Text>
    </View>
  );
}

/** A state in place of the rows: a title, a line, and one action when there is one. */
function Notice({
  title,
  line,
  action,
}: {
  readonly title: string;
  readonly line: string;
  readonly action?: { readonly label: string; readonly onPress: () => void };
}) {
  const palette = usePalette();
  return (
    <View style={styles.notice}>
      <Text accessibilityRole="header" style={[styles.noticeTitle, { color: palette['text.primary'] }]}>
        {title}
      </Text>
      <Text style={[styles.caption, { color: palette['text.secondary'] }]}>{line}</Text>
      {action !== undefined && <ActionButton label={action.label} variant="secondary" onPress={action.onPress} />}
    </View>
  );
}

function Caption({ text }: { readonly text: string }) {
  const palette = usePalette();
  return <Text style={[styles.caption, { color: palette['text.tertiary'] }]}>{text}</Text>;
}

const styles = StyleSheet.create({
  row: {
    minHeight: 56,
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacingTokens['space.3'],
    paddingRight: spacingTokens['space.2'],
  },
  accent: {
    alignSelf: 'stretch',
    width: 3,
    borderRadius: radiusTokens['radius.full'],
  },
  dimmed: {
    opacity: 0.6,
  },
  mark: {
    width: 20,
    height: 20,
    borderWidth: 1,
    borderRadius: radiusTokens['radius.full'],
    alignItems: 'center',
    justifyContent: 'center',
  },
  markText: {
    fontSize: typeTokens['a-caption'].size,
    lineHeight: typeTokens['a-caption'].lineHeight,
    fontWeight: '600',
  },
  names: {
    flex: 1,
  },
  title: {
    fontSize: typeTokens['a-body'].size,
    lineHeight: typeTokens['a-body'].lineHeight,
  },
  caption: {
    fontSize: typeTokens['a-caption'].size,
    lineHeight: typeTokens['a-caption'].lineHeight,
  },
  notice: {
    gap: spacingTokens['space.2'],
  },
  noticeTitle: {
    fontSize: typeTokens['a-body'].size,
    lineHeight: typeTokens['a-body'].lineHeight,
    fontWeight: '600',
  },
});
