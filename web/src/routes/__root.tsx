import type { QueryClient } from '@tanstack/react-query';
import {
  createRootRouteWithContext,
  Outlet,
  retainSearchParams,
} from '@tanstack/react-router';
import { useCallback, useState } from 'react';
import { AuthRequiredGate } from '../components/AuthRequiredGate';
import { CommandPalette } from '../components/CommandPalette';
import { AppShell } from '../components/layout/AppShell';
import {
  OpenSearchContext,
  PageNotFound,
} from '../components/layout/RouteStates';
import { UpstreamStatesProvider } from '../lib/hooks/useUpstreamStates';
import {
  PreviewControls,
  PreviewProvider,
  type PreviewSearch,
  validatePreviewSearch,
} from '../lib/previewControls';

export const Route = createRootRouteWithContext<{ queryClient: QueryClient }>()(
  {
    validateSearch: validatePreviewSearch,
    search: {
      middlewares: [
        // Only what every page reads. A page's own filters, such as the
        // provider and range of Logs, must not follow the reader elsewhere.
        retainSearchParams<PreviewSearch>(['previewProviders']),
      ],
    },
    component: RootLayout,
    notFoundComponent: PageNotFound,
  },
);

function RootLayout() {
  const [palette, setPalette] = useState({ open: false, query: '' });
  const openPalette = useCallback(
    (query = '') => setPalette({ open: true, query }),
    [],
  );
  return (
    <AuthRequiredGate>
      <PreviewProvider>
        <UpstreamStatesProvider>
          <AppShell onCommandPalette={() => openPalette()}>
            <OpenSearchContext value={openPalette}>
              <Outlet />
            </OpenSearchContext>
          </AppShell>
          <CommandPalette
            open={palette.open}
            initialQuery={palette.query}
            onOpenChange={(open) => setPalette({ open, query: '' })}
          />
        </UpstreamStatesProvider>
        <PreviewControls />
      </PreviewProvider>
    </AuthRequiredGate>
  );
}
