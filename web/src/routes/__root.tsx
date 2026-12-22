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
        ({ search, next }) =>
          retainSearchParams<PreviewSearch>([
            'previewProviders',
            'provider',
            'range',
          ])({ search, next }),
      ],
    },
    component: RootLayout,
    notFoundComponent: PageNotFound,
  },
);

function RootLayout() {
  const [paletteOpen, setPaletteOpen] = useState(false);
  const openPalette = useCallback(() => setPaletteOpen(true), []);
  return (
    <AuthRequiredGate>
      <PreviewProvider>
        <UpstreamStatesProvider>
          <AppShell onCommandPalette={openPalette}>
            <OpenSearchContext value={openPalette}>
              <Outlet />
            </OpenSearchContext>
          </AppShell>
          <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} />
        </UpstreamStatesProvider>
        <PreviewControls />
      </PreviewProvider>
    </AuthRequiredGate>
  );
}
