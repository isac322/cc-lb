import { Button, Hint } from '../ui/primitives';

/**
 * Moves a stored credential to workload identity. While the server cannot, it
 * stays in place and says why on hover, focus or tap.
 */
export function SwitchToWif({
  onSwitch,
  blocked,
}: {
  onSwitch: () => void;
  blocked?: string;
}) {
  return (
    <Hint label={blocked} openOnActivate={blocked !== undefined}>
      <Button
        variant="ghost"
        // Not `disabled`, which would keep the reason from the keyboard.
        aria-disabled={blocked !== undefined || undefined}
        className={blocked === undefined ? undefined : 'control-disabled'}
        onClick={() => {
          if (blocked === undefined) onSwitch();
        }}
      >
        Switch to workload identity
      </Button>
    </Hint>
  );
}
