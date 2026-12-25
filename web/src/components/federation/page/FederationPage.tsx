import { Plus } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { type FederationIssuer, isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { shortIssuerHost } from '../../../lib/federationRuleSummary';
import { type Numbers, useNumbers } from '../../../lib/numbers';
import { PAGE_TITLE_ID } from '../../layout/pageTitle';
import { useShellTitle } from '../../layout/shellTitle';
import {
  DetailHeaderSkeleton,
  DetailPane,
  focusDetailTitle,
} from '../../ui/DetailPane';
import { EntityList, type EntityListRowContent } from '../../ui/EntityList';
import { LoadFailure } from '../../ui/LoadFailure';
import { NoMatches } from '../../ui/NoMatches';
import { DocumentFrame, SplitFrame, useSplitLayout } from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button } from '../../ui/primitives';
import { SearchInput } from '../../ui/SearchInput';
import { useDetailSwapFocus } from '../../ui/useDetailSwapFocus';
import {
  ADD_PROVIDER_TITLE_ID,
  AddProvider,
  type WizardPlace,
  type WizardStep,
} from './AddProvider';
import { IssuerDrawer, RuleDrawer } from './EditorDrawers';
import { IssuerDetail, SectionSkeleton } from './IssuerDetail';
import { PlainPane, SigningKeysDetail, UnmatchedDetail } from './OtherDetails';
import { RiskDialogs, type RiskyAction } from './RiskDialogs';
import { countOf } from './ruleWords';
import { type FederationData, useFederationData } from './useFederationData';
import { useSwitches } from './useSwitches';

const SIGNING_KEYS = 'signing-keys';
const UNMATCHED = 'unmatched';
const KEYS_NAME = 'Signing keys';
const UNMATCHED_NAME = 'Unmatched identities';
/** The row that stands in for the list while there is no provider. */
const NO_PROVIDER = 'none';

export interface FederationSearch {
  /** `setup` adds a provider with an agent, `manual` by hand. */
  tab?: 'config' | 'setup' | 'manual';
  /** A provider ID, `signing-keys` or `unmatched`. */
  selectedId?: string;
  /** Opens the rule form of the selected provider once. */
  dialog?: 'add-rule';
  /** Where adding by hand is; nothing while it starts. */
  step?: Exclude<WizardStep, 'provider'>;
  /** Filters the list. */
  q?: string;
}

export type EditorRequest =
  | { kind: 'issuer'; issuerId: string }
  | { kind: 'rule'; issuerId: string; ruleId: string | null };

type Entry =
  | { id: string; kind: 'issuer'; issuer: FederationIssuer }
  | { id: string; kind: 'keys' | 'unmatched' | 'none' };

const NO_FILTERS = [{ value: 'all', label: 'All' }] as const;
const NO_VIEW = { q: '', filter: 'all', sort: 'all' } as const;

function issuerCaption(
  issuer: FederationIssuer,
  data: FederationData,
  { exact, context }: Numbers,
) {
  const rules = data.rulesByIssuer
    ? countOf(data.rulesByIssuer.get(issuer.id)?.length ?? 0, 'rule', context)
    : null;
  const identities = data.identitiesByIssuer
    ? `${exact(data.identitiesByIssuer.get(issuer.id)?.length ?? 0)}${data.identitiesCapped ? '+' : ''} signed in`
    : null;
  return [rules, identities].filter(Boolean).join(', ');
}

function rowOf(
  entry: Entry,
  data: FederationData,
  numbers: Numbers,
): EntityListRowContent {
  switch (entry.kind) {
    case 'issuer': {
      const { issuer } = entry;
      return {
        name: issuer.name,
        muted: !issuer.enabled,
        trailing: issuer.enabled ? undefined : (
          <span className="font-normal text-text-faint">Off</span>
        ),
        caption: (
          <>
            <span className="block">
              {issuerCaption(issuer, data, numbers)}
            </span>
            <span className="block">
              {shortIssuerHost(issuer.issuer_url)}
              {issuer.proxy_header ? ', by proxy header' : ''}
            </span>
          </>
        ),
        title: issuer.issuer_url,
      };
    }
    case 'keys': {
      const { keysQuery } = data;
      const keys = keysQuery.data?.signing_keys;
      const active = keys?.filter(({ status }) => status === 'active').length;
      return {
        name: KEYS_NAME,
        caption: keysQuery.isError
          ? 'Could not load'
          : !keys
            ? 'Loading…'
            : active
              ? `${numbers.exact(active)} signing, ${countOf(keys.length, 'key', numbers.context)} in all`
              : 'None yet',
      };
    }
    case 'unmatched':
      return {
        name: UNMATCHED_NAME,
        trailing: numbers.exact(data.unmatched.length),
        caption: null,
      };
    case 'none':
      return {
        name: 'No identity provider yet',
        caption: null,
      };
  }
}

export function FederationPage({
  search,
  onSearch,
  onWizard,
  onLeaveWizard,
}: {
  search: FederationSearch;
  /** Goes to a view; the search text stays unless `q` is given. */
  onSearch: (next: FederationSearch, options?: { replace?: boolean }) => void;
  onWizard: (place: WizardPlace, options?: { replace: boolean }) => void;
  /** Leaves none of the wizard in the history. */
  onLeaveWizard: (issuerId?: string) => void;
}) {
  const can = useOrdinaryPermission();
  const canEditIssuers = can('federation_issuers:write');
  const canEditRules = can('federation_rules:write');
  const canUnlink = can('federation_identities:delete');
  const data = useFederationData();
  const layout = useSplitLayout();
  const numbers = useNumbers();
  const { turnOnIssuer, turnOnRule } = useSwitches(data);
  const query = search.q ?? '';
  const { tab, selectedId: requested } = search;
  const setQuery = (q: string) =>
    onSearch(
      { tab, selectedId: requested, q: q || undefined },
      { replace: true },
    );
  const [editor, setEditor] = useState<{
    request: EditorRequest;
    open: boolean;
    session: number;
  } | null>(null);
  const [risk, setRisk] = useState<{
    action: RiskyAction;
    open: boolean;
  } | null>(null);

  const { issuersQuery } = data;
  const issuers = issuersQuery.data?.issuers;
  const loading = issuers === undefined && !issuersQuery.isError;
  const needle = query.trim().toLowerCase();
  const matches = (...texts: string[]) =>
    !needle || texts.some((text) => text.toLowerCase().includes(needle));
  const allProviders = [...(issuers ?? [])].sort(
    (a, b) => Number(b.enabled) - Number(a.enabled),
  );
  const providers = allProviders.filter(({ name, issuer_url, id }) =>
    matches(name, issuer_url, id),
  );
  const entries: Entry[] = [
    ...(issuers?.length === 0
      ? [{ id: NO_PROVIDER, kind: 'none' as const }]
      : providers.map((issuer) => ({
          id: issuer.id,
          kind: 'issuer' as const,
          issuer,
        }))),
    ...(matches(KEYS_NAME)
      ? [{ id: SIGNING_KEYS, kind: 'keys' as const }]
      : []),
    ...(data.unmatched.length > 0 && matches(UNMATCHED_NAME)
      ? [{ id: UNMATCHED, kind: 'unmatched' as const }]
      : []),
  ];

  const fallbackId = layout.sideBySide
    ? (allProviders[0]?.id ?? (issuers ? NO_PROVIDER : undefined))
    : undefined;
  // The "none" row disappears with the first provider; its address then means
  // the plain page.
  const requestedId =
    search.selectedId === NO_PROVIDER && issuers?.length
      ? undefined
      : search.selectedId;
  const selectedId = requestedId ?? fallbackId;
  const selected = issuers?.find(({ id }) => id === selectedId);
  const select = (id: string | undefined) => onSearch({ selectedId: id });
  const back = () => select(undefined);
  const adding = search.tab === 'setup' || search.tab === 'manual';
  // The button that swapped the view is gone, so the new view's title takes
  // focus. Arriving from another page is the shell's job.
  const wasAdding = useRef(adding);
  useEffect(() => {
    if (wasAdding.current === adding) return;
    wasAdding.current = adding;
    if (!adding && search.selectedId) {
      focusDetailTitle(search.selectedId);
      return;
    }
    document
      .getElementById(adding ? ADD_PROVIDER_TITLE_ID : PAGE_TITLE_ID)
      ?.focus({ preventScroll: true });
  }, [adding, search.selectedId]);

  // A copied address names the provider on screen.
  const unnamed =
    !adding && !search.selectedId && !search.dialog && layout.sideBySide
      ? allProviders[0]?.id
      : undefined;
  useEffect(() => {
    if (unnamed) onSearch({ selectedId: unnamed }, { replace: true });
  }, [unnamed, onSearch]);

  useShellTitle(
    null,
    adding
      ? 'Add identity provider'
      : search.selectedId === SIGNING_KEYS
        ? KEYS_NAME
        : search.selectedId === UNMATCHED
          ? UNMATCHED_NAME
          : search.selectedId
            ? selected?.name
            : undefined,
  );

  useDetailSwapFocus(adding ? undefined : (selected?.id ?? search.selectedId));

  const openEditor = (request: EditorRequest) =>
    setEditor((prev) => ({
      request,
      open: true,
      session: (prev?.session ?? 0) + 1,
    }));
  const closeEditor = () =>
    setEditor((prev) => prev && { ...prev, open: false });

  // `?dialog=add-rule` opens the form once and leaves the address.
  const wantsRule = search.dialog === 'add-rule' ? selected?.id : undefined;
  useEffect(() => {
    if (!wantsRule) return;
    if (canEditRules) {
      setEditor((prev) => ({
        request: { kind: 'rule', issuerId: wantsRule, ruleId: null },
        open: true,
        session: (prev?.session ?? 0) + 1,
      }));
    }
    onSearch({ selectedId: wantsRule }, { replace: true });
  }, [wantsRule, canEditRules, onSearch]);

  const onRisk = (action: RiskyAction) => {
    if (action.kind === 'switch-issuer') {
      const issuer = issuers?.find(({ id }) => id === action.id);
      if (issuer && !issuer.enabled) {
        void turnOnIssuer(issuer);
        return;
      }
    }
    if (action.kind === 'switch-rule') {
      const rule = data.rulesQuery.data?.rules.find(
        ({ id }) => id === action.id,
      );
      if (rule && !rule.enabled) {
        void turnOnRule(rule);
        return;
      }
    }
    setRisk({ action, open: true });
  };

  const everythingDenied = [
    issuersQuery,
    data.rulesQuery,
    data.identitiesQuery,
    data.keysQuery,
  ].every(({ error }) => isPermissionDenied(error));
  if (everythingDenied) {
    return (
      <DocumentFrame title="Federation">
        <PermissionState />
      </DocumentFrame>
    );
  }

  if (adding) {
    return (
      <AddProvider
        path={search.tab === 'manual' ? 'manual' : 'agent'}
        place={search.step ?? 'provider'}
        onGo={onWizard}
        data={data}
        canCreate={canEditIssuers && canEditRules}
        onLeave={(issuerId) => {
          void data.refetch();
          onLeaveWizard(issuerId);
        }}
      />
    );
  }

  const addButtons = (
    <div className="flex flex-wrap gap-2">
      <Button
        variant="primary"
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        onClick={() => onSearch({ tab: 'setup' })}
      >
        Add provider
      </Button>
      <Button
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        onClick={() => onSearch({ tab: 'manual' })}
      >
        Add by hand
      </Button>
    </div>
  );

  const listProblem =
    issuersQuery.isError && !issuers ? (
      isPermissionDenied(issuersQuery.error) ? (
        <PermissionState />
      ) : (
        <LoadFailure
          what="identity providers"
          error={issuersQuery.error}
          onRetry={issuersQuery.refetch}
          retrying={issuersQuery.isFetching}
        />
      )
    ) : null;

  const detailOpen =
    requestedId !== undefined && (!listProblem || requestedId === SIGNING_KEYS);

  const detail = (): ReactNode => {
    if (selectedId === SIGNING_KEYS) {
      return (
        <SigningKeysDetail
          id={SIGNING_KEYS}
          data={data}
          canRotate={can('federation_signing_keys:rotate')}
          canRetire={can('federation_signing_keys:retire')}
          onBack={back}
          onRisk={onRisk}
        />
      );
    }
    if (selectedId === UNMATCHED && data.identitiesByIssuer) {
      return (
        <UnmatchedDetail
          id={UNMATCHED}
          data={data}
          canUnlink={canUnlink}
          onBack={back}
          onRisk={onRisk}
        />
      );
    }
    // The list says why; without it no provider can be shown.
    if (listProblem) return null;
    if (!issuers || selectedId === UNMATCHED) {
      return (
        <DetailPane header={<DetailHeaderSkeleton />}>
          <SectionSkeleton label="Loading identity providers" />
        </DetailPane>
      );
    }
    if (selected) {
      return (
        <IssuerDetail
          key={selected.id}
          issuer={selected}
          data={data}
          canEditIssuers={canEditIssuers}
          canEditRules={canEditRules}
          canUnlink={canUnlink}
          onBack={back}
          onEdit={openEditor}
          onRisk={onRisk}
        />
      );
    }
    if (selectedId !== undefined && selectedId !== NO_PROVIDER) {
      return (
        <PlainPane
          id={selectedId}
          title="This identity provider no longer exists"
          onBack={back}
        >
          <div className="flex max-w-[65ch] flex-col items-start gap-5 text-body text-text-muted">
            <Button onClick={back}>Show identity providers</Button>
          </div>
        </PlainPane>
      );
    }
    return (
      <PlainPane
        id={NO_PROVIDER}
        title="Sign in without proxy keys"
        onBack={back}
      >
        <div className="flex max-w-[65ch] flex-col items-start gap-5 text-body text-text-muted">
          <p>
            People sign in with your identity provider instead of a proxy key.
          </p>
          {layout.sideBySide ? null : addButtons}
        </div>
      </PlainPane>
    );
  };

  const editing = editor
    ? issuers?.find(({ id }) => id === editor.request.issuerId)
    : undefined;
  const editingRule =
    editor?.request.kind === 'rule' && editor.request.ruleId
      ? data.rulesQuery.data?.rules.find(
          ({ id }) =>
            editor.request.kind === 'rule' && id === editor.request.ruleId,
        )
      : null;

  return (
    <>
      <SplitFrame
        layout={layout}
        detailOpen={detailOpen}
        data-testid="federation-split"
      >
        <EntityList<Entry, 'all', 'all'>
          title="Federation"
          noun="identity providers"
          action={null}
          toolbarWhileLoading
          loading={loading}
          totalCount={entries.length}
          result={{ visible: entries, narrowed: false, toolbar: true }}
          toolbar={{
            view: NO_VIEW,
            filterOptions: NO_FILTERS,
            sortOptions: NO_FILTERS,
            onViewChange: () => {},
            onClear: () => setQuery(''),
          }}
          toolbarSlot={
            <div className="flex flex-col gap-3">
              {addButtons}
              <SearchInput
                aria-label="Find an identity provider"
                value={query}
                placeholder="Search"
                onValueChange={setQuery}
              />
              {listProblem}
              {!listProblem && needle && entries.length === 0 ? (
                <NoMatches
                  noun="identity providers"
                  query={query}
                  onClear={() => setQuery('')}
                />
              ) : null}
            </div>
          }
          groupLabel={(entry) =>
            entry.kind === 'issuer' || entry.kind === 'none'
              ? 'Identity providers'
              : 'Tokens and links'
          }
          getId={(entry) => entry.id}
          renderRow={(entry) => rowOf(entry, data, numbers)}
          rowLink={(entry) => ({
            to: '/federation',
            search: { selectedId: entry.id, q: search.q },
          })}
          selectedId={selectedId}
          onSelect={select}
          empty={null}
          skeletonTestId="federation-row-skeleton"
        />
        {layout.sideBySide || detailOpen ? detail() : null}
      </SplitFrame>
      {editor && editing && editor.request.kind === 'issuer' ? (
        <IssuerDrawer
          key={editor.session}
          open={editor.open}
          onClose={closeEditor}
          issuer={editing}
          data={data}
        />
      ) : null}
      {editor &&
      editing &&
      editingRule !== undefined &&
      editor.request.kind === 'rule' ? (
        <RuleDrawer
          key={editor.session}
          open={editor.open}
          onClose={closeEditor}
          issuer={editing}
          rule={editingRule}
          data={data}
        />
      ) : null}
      <RiskDialogs
        action={risk?.action ?? null}
        open={risk?.open ?? false}
        onClose={() => setRisk((prev) => prev && { ...prev, open: false })}
        onSwitchTo={(action) => setRisk({ action, open: true })}
        onIssuerDeleted={() =>
          onSearch({ selectedId: undefined }, { replace: true })
        }
        data={data}
      />
    </>
  );
}
