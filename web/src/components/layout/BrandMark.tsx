/**
 * The mark: the let-gate — two squared brackets facing each other so they form
 * a gate, with one accent lane passing through it. Master geometry from
 * `assets/brand/tools/brand.py` on a 64-unit grid. `size` in px.
 */
export function BrandMark({ size = 24 }: { size?: number }) {
  return (
    <svg
      aria-hidden="true"
      className="shrink-0"
      height={size}
      viewBox="0 0 64 64"
      width={size}
    >
      <path d="M11 14H27V20.5H18V43.5H27V50H11Z" fill="var(--color-text)" />
      <path d="M53 14H37V20.5H46V43.5H37V50H53Z" fill="var(--color-text)" />
      <rect fill="var(--color-accent)" height={50} width={5} x={29.5} y={7} />
    </svg>
  );
}
