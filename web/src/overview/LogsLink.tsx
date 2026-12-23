import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { useOrdinaryPermission } from '../lib/authSession';
import { type LogsLinkTarget, logsLink } from '../lib/links';

/**
 * A link to Logs for roles that can open it. Others get `plain` instead, or
 * nothing when the link is all there is.
 */
export function LogsLink({
  target,
  label,
  className,
  plain = null,
  children,
}: {
  target: LogsLinkTarget;
  label?: string;
  className: string;
  plain?: ReactNode;
  children: ReactNode;
}) {
  if (!useOrdinaryPermission()('request_events:list')) return plain;
  return (
    <Link {...logsLink(target)} aria-label={label} className={className}>
      {children}
    </Link>
  );
}
