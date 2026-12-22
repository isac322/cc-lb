import type { ReactNode } from 'react';
import { Button, Notice } from '../ui/primitives';

/** Someone else saved first: nothing is overwritten until the user decides. */
export function EditConflict({
  title,
  children,
  onKeep,
  onDiscard,
}: {
  title: string;
  /** What is saved now. */
  children: ReactNode;
  /** Absent when the changes can no longer be saved. */
  onKeep?: (() => void) | undefined;
  onDiscard: () => void;
}) {
  return (
    <Notice tone="warning" title={title}>
      <p>{children}</p>
      <div className="mt-3 flex flex-wrap gap-2">
        {onKeep ? (
          <Button onClick={onKeep}>Load latest and keep my changes</Button>
        ) : null}
        <Button variant="ghost" onClick={onDiscard}>
          Discard mine
        </Button>
      </div>
    </Notice>
  );
}
