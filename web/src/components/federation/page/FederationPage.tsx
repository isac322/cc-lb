import { type ReactNode, useEffect, useRef, useState } from 'react';
import { type FederationIssuer, isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { serverSentence } from '../../../lib/errors';
import { shortIssuerHost } from '../../../lib/federationRuleSummary';
import { PAGE_TITLE_ID } from '../../layout/pageTitle';
import { useShellTitle } from '../../layout/shellTitle';
import {
  DetailHeaderSkeleton,
  DetailPane,
  focusDetailTitle,
} from '../../ui/DetailPane';
import { EntityList, type EntityListRowContent } from '../../ui/EntityList';
import { NoMatches } from '../../ui/NoMatches';
import { DocumentFrame, SplitFrame, useSplitLayout } from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, Notice } from '../../ui/primitives';
import { SearchInput } from '../../ui/SearchInput';
import { ADD_PROVIDER_TITLE_ID, AddProvider } from './AddProvider';
import { IssuerDrawer, RuleDrawer } from './EditorDrawers';
import { IssuerDetail, SectionSkeleton } from './IssuerDetail';
import { PlainPane, SigningKeysDetail, UnmatchedDetail } from './OtherDetails';
import { RiskDialogs, type RiskyAction } from './RiskDialogs';
import { countOf } from './ruleWords';
import { type FederationData, useFederationData } from './useFederationData';

const SIGNING_KEYS = 'signing-keys';
const UNMATCHED = 'unmatched';
/** The row that stands in for the list while there is no provider. */
const NO_PROVIDER = 'none';

export interface FederationSearch {
  /** `setup` adds a provider with an agent, `manual` by hand. */
  tab?: 'config' | 'setup' | 'manual';
  /** A provider ID, `signing-keys` or `unmatched`. */
  selectedId?: string;
  /** Opens the rule form of the selected provider once. */
  dialog?: 'add-rule';
}

export type EditorRequest =
  | { kind: 'issuer'; issuerId: string }
  | { kind: 'rule'; issuerId: string; ruleId: string | null };

type Entry =
  | { id: string; kind: 'issuer'; issuer: FederationIssuer }
  | { id: string; kind: 'keys' | 'unmatched' | 'none' };

const NO_FILTERS = [{ value: 'all', label: 'All' }] as const;
const NO_VIEW = { q: '', filter: 'all', sort: 'all' } as const;

function issuerCaption(issuer: FederationIssuer, data: FederationData) {
  const rules = data.rulesByIssuer
    ? countOf(data.rulesByIssuer.get(issuer.id)?.length ?? 0, 'rule')
    : null;
  const identities = data.identitiesByIssuer
    ? `${(data.identitiesByIssuer.get(issuer.id)?.length ?? 0).toLocaleString()}${data.identitiesCapped ? '+' : ''} signed in`
    : null;
  return [rules, identities].filter(Boolean).join(', ');
}

function rowOf(entry: Entry, data: FederationData): EntityListRowContent {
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
            <span className="block">{issuerCaption(issuer, data)}</span>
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
        name: 'Signing keys',
        caption: keysQuery.isError ? (
          <span className="text-danger-text">Could not load</span>
        ) : !keys ? (
          'Loading…'
        ) : active ? (
          `${active.toLocaleString()} signing, ${countOf(keys.length, 'key')} in all`
        ) : (
          'None yet'
        ),
      };
    }
    case 'unmatched':
      return {
        name: 'Unmatched identities',
        trailing: data.unmatched.length.toLocaleString(),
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
}: {
  search: FederationSearch;
  onSearch: (next: FederationSearch, options?: { replace?: boolean }) => void;
}) {
  const can = useOrdinaryPermission();
  const canEditIssuers = can('federation_issuers:write');
  const canEditRules = can('federation_rules:write');
  const canUnlink = can('federation_identities:delete');
  const data = useFederationData();
  const layout = useSplitLayout();
  const [query, setQuery] = useState('');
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
  const providers = (issuers ?? [])
    .filter(
      ({ name, issuer_url, id }) =>
        !needle ||
        [name, issuer_url, id].some((text) =>
          text.toLowerCase().includes(needle),
        ),
    )
    .sort((a, b) => Number(b.enabled) - Number(a.enabled));
  const entries: Entry[] = [
    ...(issuers?.length === 0
      ? [{ id: NO_PROVIDER, kind: 'none' as const }]
      : providers.map((issuer) => ({
          id: issuer.id,
          kind: 'issuer' as const,
          issuer,
        }))),
    { id: SIGNING_KEYS, kind: 'keys' },
    ...(data.unmatched.length > 0
      ? [{ id: UNMATCHED, kind: 'unmatched' as const }]
      : []),
  ];

  const fallbackId = layout.sideBySide
    ? (providers[0]?.id ?? (issuers ? NO_PROVIDER : undefined))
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

  useShellTitle(
    null,
    adding
      ? 'Add identity provider'
      : search.selectedId === SIGNING_KEYS
        ? 'Signing keys'
        : search.selectedId === UNMATCHED
          ? 'Unmatched identities'
          : search.selectedId
            ? selected?.name
            : undefined,
  );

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
        initialPath={search.tab === 'manual' ? 'manual' : 'agent'}
        data={data}
        canCreate={canEditIssuers && canEditRules}
        onLeave={(issuerId) => {
          void data.refetch();
          onSearch({ selectedId: issuerId });
        }}
      />
    );
  }

  const addButtons = (
    <div className="flex flex-wrap gap-2">
      <Button variant="primary" onClick={() => onSearch({ tab: 'setup' })}>
        Automated setup
      </Button>
      <Button onClick={() => onSearch({ tab: 'manual' })}>Add by hand</Button>
    </div>
  );

  const listProblem =
    issuersQuery.isError && !issuers ? (
      isPermissionDenied(issuersQuery.error) ? (
        <PermissionState />
      ) : (
        <Notice
          tone="danger"
          title="Could not load identity providers"
          action={
            <Button onClick={() => void issuersQuery.refetch()}>Retry</Button>
          }
        >
          {serverSentence(issuersQuery.error)}
        </Notice>
      )
    ) : null;

  const detail = (): ReactNode => {
    if (selectedId === SIGNING_KEYS) {
      return (
        <SigningKeysDetail
          id={SIGNING_KEYS}
          data={data}
          canRotate={can('federation_signing_keys:rotate')}
          canRetire={can('federation_signing_keys:retire')}
          onBack={back}
          onRisk={(action) => setRisk({ action, open: true })}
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
          onRisk={(action) => setRisk({ action, open: true })}
        />
      );
    }
    if (listProblem) {
      return (
        <DetailPane header={<div className="h-5 shrink-0" />}>
          {listProblem}
        </DetailPane>
      );
    }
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
          onRisk={(action) => setRisk({ action, open: true })}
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
        detailOpen={requestedId !== undefined}
        data-testid="federation-split"
      >
        <EntityList<Entry, 'all', 'all'>
          title="Federation"
          noun="identity providers"
          action={null}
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
              {/* Stacked panes show no detail, which says it otherwise. */}
              {layout.sideBySide || requestedId ? null : listProblem}
              {needle && providers.length === 0 && issuers?.length ? (
                <NoMatches
                  noun="identity providers"
                  query={query}
                  clearLabel="Clear search"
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
          renderRow={(entry) => rowOf(entry, data)}
          selectedId={selectedId}
          onSelect={select}
          empty={null}
          skeletonTestId="federation-row-skeleton"
        />
        {layout.sideBySide || requestedId !== undefined ? detail() : null}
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
        onIssuerDeleted={back}
        data={data}
      />
    </>
  );
}
