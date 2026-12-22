import { Plus } from 'lucide-react';
import { useUpstreams } from '../../lib/queries';
import { Button, EmptyState } from '../ui/primitives';
import { OnboardingLink } from './OnboardingLink';

const plus = <Plus aria-hidden="true" strokeWidth={1.75} />;

/** Upstreams list with none configured: what an upstream is and how to add one. */
export function UpstreamsListEmpty({
  onCreate,
}: {
  readonly onCreate?: () => void;
}) {
  return (
    <EmptyState
      headingLevel={2}
      title="No upstreams yet"
      description="An upstream is a provider subscription or API key that requests are sent through. Nothing can be served until there is one."
      action={
        onCreate ? (
          <Button variant="primary" iconLeft={plus} onClick={onCreate}>
            Add upstream
          </Button>
        ) : undefined
      }
    />
  );
}

/**
 * Principals list with none created. Without an upstream the operator is
 * pointed there first, since a principal's requests have nowhere to go.
 */
export function PrincipalsListEmpty({
  onCreate,
}: {
  readonly onCreate?: () => void;
}) {
  const upstreams = useUpstreams();
  const needsUpstream = upstreams.data?.upstreams.length === 0;
  return (
    <EmptyState
      headingLevel={2}
      title="No principals yet"
      description={
        needsUpstream && onCreate
          ? 'A principal is a person or service that sends requests, with its own keys and caps. Add an upstream first so those requests have somewhere to go.'
          : 'A principal is a person or service that sends requests, with its own keys and caps.'
      }
      action={
        !onCreate ? undefined : needsUpstream ? (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <Button iconLeft={plus} onClick={onCreate}>
              Add principal
            </Button>
            <OnboardingLink target="new-upstream">
              Add an upstream first
            </OnboardingLink>
          </div>
        ) : (
          <Button variant="primary" iconLeft={plus} onClick={onCreate}>
            Add principal
          </Button>
        )
      }
    />
  );
}
