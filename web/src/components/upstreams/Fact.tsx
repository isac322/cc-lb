import type { ReactNode } from 'react';
import { DetailFact } from '../ui/DetailPane';

/** One read-only value of a section; editable ones are a `ValueRow` below. */
export function Fact({
  label,
  value,
  note,
  'data-testid': testId,
}: {
  label: ReactNode;
  value: ReactNode;
  note?: ReactNode;
  'data-testid'?: string;
}) {
  return (
    <DetailFact label={label} hint={note}>
      <span data-testid={testId} className="font-medium wrap-anywhere">
        {value}
      </span>
    </DetailFact>
  );
}
