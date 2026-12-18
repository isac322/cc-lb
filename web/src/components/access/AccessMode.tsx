import { type ReactNode, useState } from 'react';
import type { AuthSession, RbacMode } from '../../lib/api';
import { MANAGER_PERMISSIONS, type ModeChange } from '../../lib/rbac';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Button, ConfirmDialog } from '../ui/primitives';

const MODES = ['off', 'shadow', 'enforce'] as const;
const LABELS: Record<RbacMode, string> = {
  off: 'Off',
  shadow: 'Shadow',
  enforce: 'Enforce',
};
const TONES: Record<RbacMode, 'neutral' | 'warn' | 'ok'> = {
  off: 'neutral',
  shadow: 'warn',
  enforce: 'ok',
};
const MODE_HELP: Record<RbacMode, string> = {
  off: 'Ordinary admin routes do not check role permissions.',
  shadow:
    'Ordinary admin routes stay open. The audit trail records requests that enforce mode would deny.',
  enforce: 'Ordinary admin routes require the matching permission.',
};

export function AccessMode({
  mode,
  etag,
  sessionKind,
  isViewingAs = false,
  can,
  pending,
  onChange,
  children,
}: {
  mode: RbacMode;
  etag: number;
  sessionKind: AuthSession['kind'];
  isViewingAs?: boolean;
  can: (permission: string) => boolean;
  pending: boolean;
  onChange: (change: ModeChange) => void;
  children?: ReactNode;
}) {
  const [review, setReview] = useState<{
    change: ModeChange;
    opener: HTMLButtonElement;
    open: boolean;
  } | null>(null);
  const index = MODES.indexOf(mode);
  const effectiveBreakGlass = sessionKind === 'break_glass' && !isViewingAs;
  const mayAdvance =
    (sessionKind === 'human' || effectiveBreakGlass) &&
    MANAGER_PERMISSIONS.every(can);
  const forward = mayAdvance ? MODES[index + 1] : undefined;
  const downgrades = effectiveBreakGlass ? MODES.slice(0, index) : [];
  const start = (to: RbacMode, opener: HTMLButtonElement) => {
    setReview({
      change: { kind: 'mode', from: mode, to, etag },
      opener,
      open: true,
    });
  };
  const downgrade =
    review != null &&
    MODES.indexOf(review.change.to) < MODES.indexOf(review.change.from);

  return (
    <section aria-label="Authorization policy">
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 rounded-md border border-subtle bg-bg-sub px-4 py-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex items-center gap-2">
            <h2 className="text-caption font-medium text-text-muted">
              Authorization mode
            </h2>
            <Badge tone={TONES[mode]}>{LABELS[mode]}</Badge>
            <HelpIcon
              label="About authorization mode"
              text={`${MODE_HELP[mode]} Role and assignment operations always check permissions.`}
            />
          </div>
          {forward || downgrades.length ? (
            <div className="flex flex-wrap items-center gap-1.5">
              {forward ? (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={pending}
                  onClick={(event) => start(forward, event.currentTarget)}
                >
                  Move to {forward}
                </Button>
              ) : null}
              {downgrades.map((to) => (
                <Button
                  key={to}
                  variant="ghost"
                  size="sm"
                  disabled={pending}
                  onClick={(event) => start(to, event.currentTarget)}
                >
                  Downgrade to {to}
                </Button>
              ))}
            </div>
          ) : null}
        </div>
        {children}
      </div>
      {review ? (
        <ConfirmDialog
          open={review.open}
          onOpenChange={(open) => setReview({ ...review, open })}
          finalFocus={() => review.opener}
          title={`${downgrade ? 'Downgrade' : 'Move'} to ${review.change.to}?`}
          description={
            downgrade
              ? 'This reopens ordinary admin routes across the entire admin fleet. Eligible authenticated actors can use those routes even without the required role permissions.'
              : review.change.to === 'shadow'
                ? 'Ordinary admin routes stay open. The audit trail records requests that enforce mode would deny.'
                : 'Ordinary admin routes will require role permissions across the entire admin fleet. Verify that operators have the access they need before continuing.'
          }
          confirmLabel={`${downgrade ? 'Downgrade' : 'Move'} to ${review.change.to}`}
          destructive={downgrade}
          confirmDisabled={
            pending || (downgrade ? sessionKind !== 'break_glass' : !mayAdvance)
          }
          onConfirm={() => onChange(review.change)}
        />
      ) : null}
    </section>
  );
}
