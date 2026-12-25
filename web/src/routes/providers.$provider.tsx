import { createFileRoute, Navigate } from '@tanstack/react-router';
import { usePreviewInstallation } from '../lib/previewControls';
import { PROVIDER_FAMILIES, PROVIDER_LABELS } from '../lib/providers';
import { OverviewLoading } from '../overview/OverviewLoading';
import { parseOverviewSearch } from '../overview/overviewSearch';
import { ProviderPage } from '../overview/ProviderPage';

export const Route = createFileRoute('/providers/$provider')({
  validateSearch: parseOverviewSearch,
  component: ProviderRoute,
});

function ProviderRoute() {
  const installation = usePreviewInstallation();
  const { provider: requested } = Route.useParams();
  const provider = PROVIDER_FAMILIES.find((family) => family === requested);
  const unlisted = installation.mode === 'unknown';
  if (unlisted && !installation.stale)
    return (
      <OverviewLoading
        title={provider ? PROVIDER_LABELS[provider] : undefined}
        pools={1}
      />
    );
  if (
    provider === undefined ||
    (!unlisted && !installation.providers.includes(provider))
  ) {
    // Replaces the entry: Back would only be sent here again.
    return <Navigate to="/" replace />;
  }
  return (
    <ProviderPage
      key={provider}
      provider={provider}
      title={PROVIDER_LABELS[provider]}
    />
  );
}
