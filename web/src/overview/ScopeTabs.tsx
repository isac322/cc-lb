import { Link } from '@tanstack/react-router';
import { TAB_CLASS } from '../components/ui/Tabs';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';

/**
 * Scopes are routes, so they are links; hidden when there is one provider. On
 * phones the items join the surrounding flex row, so the time range can share
 * the last line.
 */
export function ScopeTabs({
  providers,
  scope,
}: {
  providers: readonly ProviderFamily[];
  scope: ProviderFamily | undefined;
}) {
  if (providers.length < 2) return <span />;
  return (
    <nav aria-label="Provider scope" className="min-w-0 max-sm:contents">
      <ul className="flex flex-wrap items-center gap-1 max-sm:contents">
        <li>
          <Link
            to="/"
            activeOptions={{ exact: true }}
            aria-current={scope === undefined ? 'page' : undefined}
            className={TAB_CLASS}
          >
            All providers
          </Link>
        </li>
        {providers.map((provider) => (
          <li key={provider}>
            <Link
              to="/providers/$provider"
              params={{ provider }}
              aria-current={scope === provider ? 'page' : undefined}
              className={TAB_CLASS}
            >
              {PROVIDER_LABELS[provider]}
            </Link>
          </li>
        ))}
      </ul>
    </nav>
  );
}
