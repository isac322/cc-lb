import { useNavigate } from '@tanstack/react-router';
import { Eye } from 'lucide-react';
import { type Ref, useState } from 'react';
import { useAuthSessionContext } from '../../lib/authSession';
import { Button } from '../ui/primitives';
import { PAGE_TITLE_ID } from './pageTitle';

/** Full-width reminder while the console shows what another role would see. */
export function RolePreviewBar({ ref }: { ref: Ref<HTMLDivElement> }) {
  const session = useAuthSessionContext();
  const navigate = useNavigate();
  const [exiting, setExiting] = useState(false);
  if (!session?.view_as) return null;
  const { role_name, role_kind } = session.view_as;
  const count = session.permissions.length;
  const exit = async () => {
    setExiting(true);
    try {
      await session.setViewAsRole(null);
      // Back where the preview is started from. The button leaves with the bar.
      await navigate({ to: '/access', search: { tab: 'roles' } });
      document.getElementById(PAGE_TITLE_ID)?.focus({ preventScroll: true });
    } finally {
      setExiting(false);
    }
  };
  return (
    <div
      ref={ref}
      role="status"
      data-testid="view-as-banner"
      className="shell-sticky sticky top-0 z-40 bg-ground"
    >
      <div className="flex items-center gap-3 bg-[color-mix(in_oklab,var(--color-warn)_16%,var(--color-ground))] px-4 py-1.5 text-body text-warn-text md:px-6">
        <Eye
          className="size-4 shrink-0"
          strokeWidth={1.75}
          aria-hidden="true"
        />
        <p className="wrap-anywhere min-w-0">
          <strong className="font-semibold">Previewing {role_name}.</strong>{' '}
          Actions you can still see are real, and Audit records them under your
          name.{' '}
          <span className="text-body-sm max-md:sr-only">
            {role_kind === 'builtin' ? 'Built-in' : 'Custom'} role, {count}{' '}
            {count === 1 ? 'permission' : 'permissions'}.
          </span>
        </p>
        <Button
          size="sm"
          variant="secondary"
          className="ml-auto"
          disabled={exiting}
          aria-label="Exit role view"
          onClick={() => void exit()}
        >
          Exit
        </Button>
      </div>
    </div>
  );
}
