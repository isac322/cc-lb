import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { SECTION_LINK_CLASS } from '../ui/primitives';

/** Where an empty state sends the operator: a page or its create dialog. */
export type OnboardingTarget = 'new-upstream' | 'new-principal' | 'principals';

/** Text link that starts an existing flow. */
export function OnboardingLink({
  target,
  children,
}: {
  readonly target: OnboardingTarget;
  readonly children: ReactNode;
}) {
  switch (target) {
    case 'new-upstream':
      return (
        <Link
          to="/upstreams"
          search={{ action: 'new' }}
          className={SECTION_LINK_CLASS}
        >
          {children}
        </Link>
      );
    case 'new-principal':
      return (
        <Link
          to="/principals"
          search={{ action: 'new' }}
          className={SECTION_LINK_CLASS}
        >
          {children}
        </Link>
      );
    case 'principals':
      return (
        <Link to="/principals" className={SECTION_LINK_CLASS}>
          {children}
        </Link>
      );
  }
}
