import { createFileRoute } from '@tanstack/react-router';
import { defaultDesign } from '../designs/registry';
import { usePreviewInstallation } from '../lib/previewControls';
import { OverviewLoading } from '../overview/OverviewLoading';
import { parseOverviewSearch } from '../overview/overviewSearch';

export const Route = createFileRoute('/')({
  validateSearch: parseOverviewSearch,
  component: OverviewRoute,
});

function OverviewRoute() {
  const installation = usePreviewInstallation();
  if (installation.mode === 'unknown' && !installation.stale) {
    return <OverviewLoading />;
  }
  const { OverviewPage } = defaultDesign;
  return <OverviewPage />;
}
