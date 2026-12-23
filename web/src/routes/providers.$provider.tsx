import { createFileRoute, Navigate } from '@tanstack/react-router';
import OverviewPage from '../designs/default/OverviewPage';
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
  if (installation.mode === 'unknown') {
    return installation.stale ? <OverviewPage /> : <OverviewLoading />;
  }
  if (provider === undefined || !installation.providers.includes(provider)) {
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
