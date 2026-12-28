import { ArrowUpRight, Star } from 'lucide-react';
import { cx, Hint } from '../ui/primitives';

const REPO_URL = 'https://github.com/isac322/cc-lb';

/** One quiet external link, weaker than every navigation item. */
export function StarOnGitHub({ collapsed = false }: { collapsed?: boolean }) {
  const link = (
    <a
      href={REPO_URL}
      target="_blank"
      rel="noopener noreferrer"
      aria-label={
        collapsed ? 'Star cc-lb on GitHub (opens in a new tab)' : undefined
      }
      className={cx(
        'inline-flex h-11 items-center gap-2.5 rounded-sm text-body-sm text-text-muted transition-colors hover:bg-overlay-5 hover:text-text lg:h-8',
        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        collapsed ? 'w-10 justify-center' : 'px-3',
      )}
    >
      <Star className="size-4 shrink-0" strokeWidth={1.75} aria-hidden="true" />
      {collapsed ? null : (
        <>
          <span className="shell-label">Star on GitHub</span>
          <span className="sr-only">(opens in a new tab)</span>
          <ArrowUpRight
            className="ml-auto size-3.5 shrink-0 text-text-faint"
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </>
      )}
    </a>
  );
  return collapsed ? (
    <Hint label="Star on GitHub" side="right" stopClickPropagation={false}>
      {link}
    </Hint>
  ) : (
    link
  );
}

/** At 56px there is no room for a version; the account menu shows it too. */
export function VersionLine({
  version,
  collapsed = false,
}: {
  version: string | null;
  collapsed?: boolean;
}) {
  return (
    <div
      className={
        collapsed
          ? 'sr-only'
          : 'wrap-anywhere px-3 text-caption text-text-faint'
      }
    >
      {version ? `cc-lb v${version}` : 'cc-lb'}
    </div>
  );
}
