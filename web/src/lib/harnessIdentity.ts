import type { RequestEventWithPhase } from './RequestEventTypes';

export const HARNESS_LABELS = {
  claude_code: 'Claude Code',
  codex: 'Codex',
  omp: 'OMP',
  opencode: 'OpenCode',
  hermes: 'Hermes',
  aside: 'Aside',
  senpi: 'Senpi',
  muse_code: 'Muse Code',
} as const;

export type MissingIdentity = 'harness' | 'session' | 'kind';

export function harnessLabel(harness: string): string {
  return Object.hasOwn(HARNESS_LABELS, harness)
    ? HARNESS_LABELS[harness as keyof typeof HARNESS_LABELS]
    : harness;
}

export function harnessDetectionLabel(detection: string | undefined): string {
  switch (detection) {
    case 'identified':
      return 'Identified';
    case 'ambiguous':
      return 'Ambiguous';
    case 'unknown':
      return 'Unknown';
    default:
      return detection ?? 'Not recorded';
  }
}

export function identifiedHarness(event: RequestEventWithPhase): string | null {
  const identity = event.harness_identity;
  return identity?.detection === 'identified'
    ? (identity.harness ?? null)
    : null;
}

export function effectiveObservedKind(
  event: RequestEventWithPhase,
): string | null {
  return event.harness_identity?.kind ?? event.request_kind ?? null;
}

export interface LogicalSessionScope {
  key: string;
  principal_id: string;
  harness: string;
  harness_session_id: string;
}

export function logicalSessionScope(
  event: RequestEventWithPhase,
): LogicalSessionScope | null {
  const harness = identifiedHarness(event);
  const session = event.harness_identity?.session_id;
  if (!event.principal_id || !harness || !session) return null;
  return {
    key: JSON.stringify([event.principal_id, harness, session]),
    principal_id: event.principal_id,
    harness,
    harness_session_id: session,
  };
}

export function displayedSession(event: RequestEventWithPhase) {
  const identity = event.harness_identity;
  return (
    identity?.session_id || event.thread_id || identity?.api_session_id || null
  );
}
