import '@fontsource-variable/hanken-grotesk';
import '@fontsource-variable/geist-mono';
import './index.css';

import { QueryClientProvider } from '@tanstack/react-query';
import { createRouter, RouterProvider } from '@tanstack/react-router';
import { bindPersistentLayer } from '@ui-sdk/core';
import { StrictMode, useEffect, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { Toaster } from 'sonner';

import { useToastClearance } from './components/kit/toastClearance';
import {
  manageOverlayEntries,
  overlayScrollKey,
} from './components/kit/useOverlayHistory';
import { PageError } from './components/layout/RouteStates';
import { NOTIFICATIONS_HOTKEY } from './components/layout/shortcuts';
import { initLocale, initTimezone } from './lib/locale';
import { queryClient } from './lib/queryClient';
import { initTheme, useTheme } from './lib/theme';
import { routeTree } from './routeTree.gen';

initTheme();
initLocale();
initTimezone();

const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultPreload: 'intent',
  defaultPreloadStaleTime: 0,
  scrollRestoration: true,
  getScrollRestorationKey: overlayScrollKey,
  defaultErrorComponent: PageError,
});

manageOverlayEntries(router);

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}

function App() {
  const { effective } = useTheme();
  const toasterLayer = useRef<HTMLDivElement>(null);
  useToastClearance(toasterLayer);

  useEffect(() => {
    const layer = toasterLayer.current;
    if (!layer?.showPopover) return;
    layer.showPopover();
    const release = bindPersistentLayer(layer);

    return () => {
      release();
      layer.hidePopover();
    };
  }, []);

  return (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
      <div
        ref={toasterLayer}
        popover="manual"
        className="inset-auto m-0 size-0 overflow-visible border-0 bg-transparent p-0"
      >
        <Toaster
          theme={effective}
          position="bottom-right"
          hotkey={NOTIFICATIONS_HOTKEY}
          closeButton
          richColors={false}
          duration={4000}
          // Clear the phone bar (`--shell-bottom` is 0 from `lg`).
          offset={{
            bottom: 'calc(var(--shell-bottom) + 24px + var(--toast-lift, 0px))',
            right: 24,
          }}
          mobileOffset={{
            bottom: 'calc(var(--shell-bottom) + 16px + var(--toast-lift, 0px))',
          }}
        />
      </div>
    </QueryClientProvider>
  );
}

// Load the browser-only QA module only in an explicitly enabled build.
if (import.meta.env.VITE_UI_SDK_QA === '1') {
  const { startUiSdkBrowser } = await import('../qa/ui-sdk-browser');
  startUiSdkBrowser();
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
