import { Button, EmptyState } from './primitives';

/** What a list shows when its search or filters leave nothing. */
export function NoMatches({
  noun,
  query = '',
  clearLabel = 'Clear filters',
  onClear,
  headingLevel = 2,
}: {
  /** Plural: "upstreams". */
  noun: string;
  query?: string | undefined;
  clearLabel?: string;
  /** Resets the search and every filter. */
  onClear: () => void;
  headingLevel?: 2 | 3 | 4;
}) {
  const searched = query.trim();
  return (
    <EmptyState
      headingLevel={headingLevel}
      title={
        <span role="status" className="wrap-anywhere">
          {searched
            ? `No ${noun} match “${searched}”`
            : `No ${noun} match these filters`}
        </span>
      }
      action={<Button onClick={onClear}>{clearLabel}</Button>}
    />
  );
}
