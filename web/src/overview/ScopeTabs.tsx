import { Link, useNavigate } from '@tanstack/react-router';
import { PHONE_QUERY } from '../components/kit/useElementWidth';
import { useMediaQuery } from '../components/layout/useMediaQuery';
import { Select } from '../components/ui/Select';
import { TAB_CLASS } from '../components/ui/Tabs';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
} from '../lib/providers';

/**
 * Scopes are routes, so they are links; a select on phones, where five tabs do
 * not fit one line. Hidden when there is one provider.
 */
export function ScopeTabs({
  providers,
  scope,
}: {
  providers: readonly ProviderFamily[];
  scope: ProviderFamily | undefined;
}) {
  const phone = useMediaQuery(PHONE_QUERY);
  const navigate = useNavigate();
  if (providers.length < 2) return <span />;
  if (phone) {
    return (
      <Select
        aria-label="Provider scope"
        className="min-w-0 flex-1 basis-[min(10rem,100%)]"
        value={scope ?? 'all'}
        options={[
          { value: 'all', label: 'All providers' },
          ...providers.map((provider) => ({
            value: provider,
            label: PROVIDER_LABELS[provider],
          })),
        ]}
        onChange={(next) => {
          const provider = PROVIDER_FAMILIES.find((family) => family === next);
          void (provider
            ? navigate({ to: '/providers/$provider', params: { provider } })
            : navigate({ to: '/' }));
        }}
      />
    );
  }
  return (
    <nav aria-label="Provider scope" className="min-w-0">
      <ul className="flex flex-wrap items-center gap-1">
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
