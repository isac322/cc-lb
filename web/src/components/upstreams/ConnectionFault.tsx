import type { ReactNode } from 'react';
import { faultNote } from '../../lib/faultNote';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import type { Upstream } from '../../lib/queries';
import type { UpstreamFault } from '../../lib/upstreamState';
import { StatusBadge } from '../ui/primitives';
import { NoticeDetails } from './page/NoticeDetails';

/** Where the header's status line jumps to; spread on the section. */
export const CONNECTION_ANCHOR = {
  id: 'upstream-connection',
  tabIndex: -1,
  className: 'scroll-mt-16 outline-none',
} as const;

/** What is wrong with how this upstream signs in; billing is told elsewhere. */
export function useConnectionFault(
  upstream: Upstream,
): UpstreamFault | undefined {
  return useUpstreamStates()
    .byId.get(upstream.id)
    ?.faults.find((fault) => fault.code !== 'billing_stopped');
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
  healthy: { tone: 'ok' | 'neutral'; label: string };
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

/** What a fault needs beyond the badge and the button, and the server's code. */
export function ConnectionProblem({
  children,
  code,
}: {
  children?: ReactNode;
  code?: string | null;
}) {
  if (!children && !code) return null;
  return (
    <div className="max-w-[65ch] text-body text-text">
      {children ? <p className="wrap-anywhere">{children}</p> : null}
      <NoticeDetails code={code} />
    </div>
  );
}
