import { useNavigate, useRouterState } from '@tanstack/react-router';
import { useCallback } from 'react';
import type { PreviewSearch } from '../../../lib/previewControls';
import { type TimePreset, useSharedTimeRange } from '../../../lib/timePresets';

/** The shared range: the URL wins, and a choice is written to both places. */
export function useUsageRange() {
  const shared = useSharedTimeRange();
  const fromUrl = useRouterState({
    select: (state) => (state.location.search as PreviewSearch).range,
  });
  const navigate = useNavigate();
  const { setRange: persist } = shared;
  const setRange = useCallback(
    (range: TimePreset) => {
      persist(range);
      void navigate({
        to: '.',
        search: (previous: Record<string, unknown>) => ({
          ...previous,
          range,
        }),
        replace: true,
        resetScroll: false,
      } as never);
    },
    [navigate, persist],
  );
  return { range: fromUrl ?? shared.range, setRange };
}
