import type { ReactNode } from 'react';
import { faultNote } from '../../lib/faultNote';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import type { Upstream } from '../../lib/queries';
import type { UpstreamFault } from '../../lib/upstreamState';
import { StatusBadge } from '../ui/primitives';
import type { ConnectionHealth } from './connectionHealth';

/** Where the header's status line jumps to; spread on the section. */
export const CONNECTION_ANCHOR = {
  id: 'upstream-connection',
  tabIndex: -1,
  className: 'scroll-mt-16 outline-none',
} as const;

/** What is wrong with how this upstream signs in; Usage tells of money and plan. */
export function useConnectionFault(
  upstream: Upstream,
): UpstreamFault | undefined {
  return useUpstreamStates()
    .byId.get(upstream.id)
    ?.faults.find(
      (fault) =>
        fault.code !== 'billing_stopped' && fault.code !== 'plan_inactive',
    );
}

/** The section's state beside its title, in the same words as the list. */
export function ConnectionBadge({
  upstream,
  fault,
  healthy,
  testId,
}: {
  upstream: Upstream;
  fault: UpstreamFault | undefined;
  /** Said while nothing is wrong. */
  healthy: ConnectionHealth;
  testId?: string;
}) {
  const note = fault ? faultNote(fault, upstream) : null;
  return (
    <span
      role="status"
      data-testid={testId}
      // The header's status line already shows a fault in the same words.
      className={note ? 'sr-only' : undefined}
    >
      <StatusBadge
        tone={note?.tone ?? healthy.tone}
        label={note?.words ?? healthy.label}
      />
    </span>
  );
}

/** What a fault needs beyond the badge and the button. */
export function ConnectionProblem({ children }: { children?: ReactNode }) {
  if (!children) return null;
  return (
    <p className="max-w-[65ch] text-body text-text wrap-anywhere">{children}</p>
  );
}
