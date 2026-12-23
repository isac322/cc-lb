import { Input } from '@ui-sdk/react/input';
import { Search } from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import { type FederationIssuer, isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { shortIssuerHost } from '../../../lib/federationRuleSummary';
import { useShellTitle } from '../../layout/shellTitle';
import { DetailHeaderSkeleton, DetailPane } from '../../ui/DetailPane';
import { EntityList, type EntityListRowContent } from '../../ui/EntityList';
import { DocumentFrame, SplitFrame, useSplitLayout } from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, cx, INPUT_SM_CLASS, Notice } from '../../ui/primitives';
import { AddProvider } from './AddProvider';
import { IssuerDrawer, RuleDrawer } from './EditorDrawers';
import { errorText } from './errors';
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
          <span className="text-danger-text">Could not be loaded</span>
        ) : !keys ? (
          'Loading…'
        ) : active ? (
          `${active.toLocaleString()} signing, ${countOf(keys.length, 'key')} in all`
        ) : (
          'None yet, created at the first sign-in'
        ),
      };
    }
    case 'unmatched':
      return {
        name: 'Unmatched identities',
        trailing: data.unmatched.length.toLocaleString(),
        caption: 'Linked through an address no longer listed',
      };
    case 'none':
      return {
        name: 'No identity provider yet',
        caption: 'Add one to let people sign in without a key',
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
    if (issuersQuery.isError && !issuers) {
      return (
        <DetailPane header={<div className="h-5 shrink-0" />}>
          {isPermissionDenied(issuersQuery.error) ? (
            <PermissionState />
          ) : (
            <Notice
              tone="danger"
              title="Could not load identity providers"
              action={
                <Button onClick={() => void issuersQuery.refetch()}>
                  Retry
                </Button>
              }
            >
              {errorText(issuersQuery.error, 'The server did not answer.')}
            </Notice>
          )}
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
            <p>
              It was deleted, or the link is wrong. People it signed in keep
              their principals.
            </p>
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
            Connect the identity provider your company already uses, such as
            Google, Okta, Microsoft Entra, Keycloak or Cloudflare Access. People
            then sign in with their work account and get their own principal.
          </p>
          <p>
            Workloads can do the same. A GitHub Actions job or a Kubernetes
            service account proves who it is and gets a short-lived token, so no
            key has to be stored.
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
              <div className="surface-raise flex flex-col gap-3 rounded-md px-4 py-3.5">
                <div className="flex flex-col gap-1">
                  <h2 className="text-title-card text-text">
                    Add an identity provider
                  </h2>
                  <p className="text-body-sm text-text-muted">
                    {
                      'Answer a question or two and copy a prompt. Your coding agent sets up the provider and cc\u2011lb.'
                    }
                  </p>
                </div>
                {addButtons}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <label className="relative block min-w-[min(100%,8rem)] flex-1">
                  <span className="sr-only">Find an identity provider</span>
                  <Search
                    aria-hidden="true"
                    strokeWidth={1.75}
                    className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-text-faint"
                  />
                  <Input
                    type="search"
                    value={query}
                    placeholder="Find"
                    onValueChange={setQuery}
                    onKeyDown={(event) => {
                      if (event.key !== 'Escape' || !query) return;
                      event.preventDefault();
                      setQuery('');
                    }}
                    className={cx(INPUT_SM_CLASS, 'pl-8')}
                  />
                </label>
              </div>
              {needle && providers.length === 0 && issuers?.length ? (
                <p role="status" className="px-3 text-body-sm text-text-muted">
                  No identity provider matches “{query.trim()}”.
                </p>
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
