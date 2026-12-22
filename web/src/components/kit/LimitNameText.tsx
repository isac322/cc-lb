import type { LimitName } from '../../lib/limitNames';

/** Where the full name fits: a pool cell, or a column head of all limits. */
const FITS = {
  cell: {
    full: 'hidden @min-[16.25rem]:inline',
    short: '@min-[16.25rem]:hidden',
  },
  column: {
    full: 'hidden @min-[12rem]:inline',
    short: '@min-[12rem]:hidden',
  },
} as const;

/**
 * A limit's short name; its title and accessible name are the full one. With
 * `fit` the full name shows as soon as the nearest container has room for it.
 */
export function LimitNameText({
  name: { full, short },
  fit,
}: {
  name: LimitName;
  fit?: keyof typeof FITS;
}) {
  if (full === short) return full;
  return (
    <span title={full}>
      <span aria-hidden="true">
        {fit ? (
          <>
            <span className={FITS[fit].full}>{full}</span>
            <span className={FITS[fit].short}>{short}</span>
          </>
        ) : (
          short
        )}
      </span>
      <span className="sr-only">{full}</span>
    </span>
  );
}
