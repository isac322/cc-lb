import { Star } from 'lucide-react';
import { useId } from 'react';
import {
  ADMIN,
  mayApply,
  type RbacRole,
  type RbacUpdate,
  type ReviewedProposal,
} from '../../lib/rbac';
import { Button, Notice } from '../ui/primitives';

export function AccessRelease({
  role,
  review,
  starred,
  can,
  pending,
  onApply,
}: {
  role: RbacRole;
  review: ReviewedProposal;
  starred: ReadonlySet<string>;
  can: (permission: string) => boolean;
  pending: boolean;
  onApply: (change: RbacUpdate) => void;
}) {
  const prerequisiteId = useId();
  const proposal = review.proposal;
  if (!proposal) return null;
  const isAdmin = role.id === ADMIN;
  const name = isAdmin ? 'Admin' : 'Viewer';
  return (
    <Notice
      tone="warning"
      className="[&>div:first-child>div]:min-w-0 [&>div:first-child>div]:flex-1"
      title={`${name} update · ${proposal.release}`}
      action={
        mayApply(role, review, can) ? (
          <Button
            size="sm"
            aria-label={`Apply ${name} update`}
            aria-describedby={
              proposal.requires_clear_default ? prerequisiteId : undefined
            }
            disabled={pending || proposal.requires_clear_default}
            onClick={() =>
              onApply({
                kind: 'apply',
                roleId: review.role_id,
                etag: review.etag,
                epoch: proposal.epoch,
                release: proposal.release,
              })
            }
          >
            Apply
          </Button>
        ) : null
      }
    >
      <p>Applies to everyone with this role.</p>
      {isAdmin && proposal.additions.length ? (
        <p>
          In enforce mode, the adopted Admin role may lack a new action until
          you apply the update.
        </p>
      ) : null}
      <div className="my-2 grid gap-x-6 gap-y-2 sm:grid-cols-2">
        <PermissionDelta
          label="Adds"
          permissions={proposal.additions}
          starred={starred}
        />
        <PermissionDelta
          label="Removes"
          permissions={proposal.removals}
          starred={starred}
        />
      </div>
      {proposal.release_notes ? (
        <p className="whitespace-pre-wrap wrap-anywhere">
          {proposal.release_notes}
        </p>
      ) : null}
      {proposal.requires_clear_default ? (
        <p id={prerequisiteId} className="font-medium text-warn-text">
          Set Default role to None before applying this update.
        </p>
      ) : null}
    </Notice>
  );
}

function PermissionDelta({
  label,
  permissions,
  starred,
}: {
  label: string;
  permissions: readonly string[];
  starred: ReadonlySet<string>;
}) {
  return (
    <div className="min-w-0">
      <p className="text-label text-text">{label}</p>
      {permissions.length ? (
        <ul className="space-y-0.5">
          {permissions.map((name) => (
            <li key={name} className="flex items-center gap-1.5">
              <code className="font-mono text-data wrap-anywhere">{name}</code>
              {starred.has(name) ? (
                <>
                  <Star
                    className="size-3 shrink-0 fill-current text-warn-text"
                    aria-hidden="true"
                  />
                  <span className="sr-only">Higher-risk permission</span>
                </>
              ) : null}
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-caption text-text-faint">None</p>
      )}
    </div>
  );
}
