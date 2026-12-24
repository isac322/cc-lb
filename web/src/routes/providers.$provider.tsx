import { createFileRoute, Navigate } from '@tanstack/react-router';
import { usePreviewInstallation } from '../lib/previewControls';
import { PROVIDER_FAMILIES, PROVIDER_LABELS } from '../lib/providers';
import { OverviewLoading } from '../overview/OverviewLoading';
import { ProviderPage } from '../overview/ProviderPage';

export const Route = createFileRoute('/providers/$provider')({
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
    return <Navigate to="/" />;
  }
  return (
    <ProviderPage
      key={provider}
      provider={provider}
      title={PROVIDER_LABELS[provider]}
    />
  );
}
