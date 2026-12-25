import {
  createFileRoute,
  useNavigate,
  useRouter,
} from '@tanstack/react-router';
import { useCallback } from 'react';
import {
  WIZARD_STEPS,
  type WizardPlace,
} from '../components/federation/page/AddProvider';
import {
  FederationPage,
  type FederationSearch,
} from '../components/federation/page/FederationPage';

export type FederationTab = NonNullable<FederationSearch['tab']>;

declare module '@tanstack/react-router' {
  interface HistoryState {
    /** Entries that adding a provider has put before this one. */
    wizardDepth?: number;
  }
}

export const Route = createFileRoute('/federation')({
  validateSearch: (search: Record<string, unknown>): FederationSearch => ({
    tab:
      search.tab === 'setup' ||
      search.tab === 'manual' ||
      search.tab === 'config'
        ? search.tab
        : undefined,
    selectedId:
      typeof search.selectedId === 'string' && search.selectedId
        ? search.selectedId
        : undefined,
    dialog: search.dialog === 'add-rule' ? search.dialog : undefined,
    step:
      search.tab === 'manual' &&
      (search.step === 'details' || search.step === 'finish')
        ? search.step
        : undefined,
    q: typeof search.q === 'string' && search.q ? search.q : undefined,
  }),
  component: FederationRoute,
});

function FederationRoute() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const router = useRouter();
  const onSearch = useCallback(
    (
      next: FederationSearch,
      options?: { replace?: boolean; wizardDepth?: number },
    ) =>
      void navigate({
        search: (prev) => ({
          tab: next.tab,
          selectedId: next.selectedId,
          dialog: next.dialog,
          step: next.step,
          q: 'q' in next ? next.q : prev.q,
        }),
        replace: options?.replace,
        state: options?.wizardDepth
          ? { wizardDepth: options.wizardDepth }
          : undefined,
        resetScroll: false,
      }),
    [navigate],
  );
  const onWizard = useCallback(
    ({ path, step }: WizardPlace, { replace = false } = {}) => {
      const depth = router.history.location.state.wizardDepth ?? 0;
      const now = router.state.location.search as FederationSearch;
      const back =
        path === 'manual' && now.tab === 'manual'
          ? WIZARD_STEPS.indexOf(now.step ?? 'provider') -
            WIZARD_STEPS.indexOf(step)
          : 0;
      // An earlier step is an earlier entry, unless a link led here.
      if (!replace && back > 0 && back <= depth) {
        router.history.go(-back);
        return;
      }
      onSearch(
        {
          tab: path === 'manual' ? 'manual' : 'setup',
          step: step === 'provider' ? undefined : step,
        },
        { replace, wizardDepth: replace ? depth : depth + 1 },
      );
    },
    [router, onSearch],
  );
  const onLeaveWizard = useCallback(
    (issuerId?: string) => {
      const leave = () => onSearch({ selectedId: issuerId }, { replace: true });
      const depth = router.history.location.state.wizardDepth ?? 0;
      if (depth === 0) {
        leave();
        return;
      }
      const stop = router.subscribe('onRendered', () => {
        stop();
        leave();
      });
      router.history.go(-depth);
    },
    [router, onSearch],
  );
  return (
    <FederationPage
      search={search}
      onSearch={onSearch}
      onWizard={onWizard}
      onLeaveWizard={onLeaveWizard}
    />
  );
}
