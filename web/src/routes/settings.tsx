import { createFileRoute, Link, useNavigate } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import {
  ChevronDown,
  ChevronRight,
  Download,
  Plus,
  Trash2,
} from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { ConfigEditorSection } from '../components/settings-config';
import { HelpIcon } from '../components/ui/HelpIcon';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Badge,
  Button,
  Card,
  CardBody,
  ConfirmDialog,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  Section,
  Skeleton,
  StatusBadge,
} from '../components/ui/primitives';
import { RelativeTime } from '../components/ui/RelativeTime';
import { Select } from '../components/ui/Select';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import {
  type ConfigHistoryResponse,
  downloadJson,
  isPermissionDenied,
} from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { formatAbsolute, useLocale, useTimezone } from '../lib/locale';
import {
  useConfigHistory,
  useDeleteOpenAiOrgReportingCredential,
  useOpenAiOrgReportingCredentials,
  useUpsertOpenAiOrgReportingCredential,
  useUpstreamCatalog,
  useUpstreams,
} from '../lib/queries';

const ALL_BCP47_LOCALES = [
  'af-ZA',
  'am-ET',
  'ar-AE',
  'ar-BH',
  'ar-DZ',
  'ar-EG',
  'ar-IQ',
  'ar-JO',
  'ar-KW',
  'ar-LB',
  'ar-LY',
  'ar-MA',
  'ar-OM',
  'ar-QA',
  'ar-SA',
  'ar-SY',
  'ar-TN',
  'ar-YE',
  'as-IN',
  'az-Latn-AZ',
  'be-BY',
  'bg-BG',
  'bn-BD',
  'bn-IN',
  'bs-BA',
  'ca-ES',
  'cs-CZ',
  'cy-GB',
  'da-DK',
  'de-AT',
  'de-CH',
  'de-DE',
  'de-LI',
  'de-LU',
  'el-CY',
  'el-GR',
  'en-AU',
  'en-CA',
  'en-GB',
  'en-IE',
  'en-IN',
  'en-NZ',
  'en-PH',
  'en-SG',
  'en-US',
  'en-ZA',
  'es-AR',
  'es-BO',
  'es-CL',
  'es-CO',
  'es-CR',
  'es-DO',
  'es-EC',
  'es-ES',
  'es-GT',
  'es-HN',
  'es-MX',
  'es-NI',
  'es-PA',
  'es-PE',
  'es-PR',
  'es-PY',
  'es-SV',
  'es-US',
  'es-UY',
  'es-VE',
  'et-EE',
  'eu-ES',
  'fa-IR',
  'fi-FI',
  'fil-PH',
  'fr-BE',
  'fr-CA',
  'fr-CH',
  'fr-FR',
  'fr-LU',
  'fr-MC',
  'ga-IE',
  'gl-ES',
  'gu-IN',
  'he-IL',
  'hi-IN',
  'hr-BA',
  'hr-HR',
  'hu-HU',
  'hy-AM',
  'id-ID',
  'is-IS',
  'it-CH',
  'it-IT',
  'ja-JP',
  'ka-GE',
  'kk-KZ',
  'km-KH',
  'kn-IN',
  'ko-KR',
  'lo-LA',
  'lt-LT',
  'lv-LV',
  'mk-MK',
  'ml-IN',
  'mn-MN',
  'mr-IN',
  'ms-BN',
  'ms-MY',
  'mt-MT',
  'nb-NO',
  'ne-NP',
  'nl-BE',
  'nl-NL',
  'nn-NO',
  'or-IN',
  'pa-IN',
  'pl-PL',
  'ps-AF',
  'pt-BR',
  'pt-PT',
  'ro-MD',
  'ro-RO',
  'ru-RU',
  'si-LK',
  'sk-SK',
  'sl-SI',
  'sq-AL',
  'sr-Cyrl-RS',
  'sr-Latn-RS',
  'sv-FI',
  'sv-SE',
  'sw-KE',
  'sw-TZ',
  'ta-IN',
  'ta-LK',
  'te-IN',
  'th-TH',
  'tr-TR',
  'uk-UA',
  'ur-IN',
  'ur-PK',
  'uz-Latn-UZ',
  'vi-VN',
  'zh-CN',
  'zh-HK',
  'zh-MO',
  'zh-SG',
  'zh-TW',
  'zu-ZA',
];

function getAvailableLocales(
  displayLocale: string,
): { tag: string; label: string }[] {
  try {
    const supported = Intl.DateTimeFormat.supportedLocalesOf(ALL_BCP47_LOCALES);
    const dn = new Intl.DisplayNames([displayLocale], { type: 'language' });
    const regionDn = new Intl.DisplayNames([displayLocale], { type: 'region' });
    const items = supported.map((tag) => {
      try {
        const loc = new Intl.Locale(tag);
        const lang = dn.of(loc.language) ?? loc.language;
        const region = loc.region
          ? (regionDn.of(loc.region) ?? loc.region)
          : '';
        const label = region
          ? `${lang} (${region}) — ${tag}`
          : `${lang} — ${tag}`;
        return { tag, label };
      } catch {
        return { tag, label: tag };
      }
    });
    items.sort((a, b) => a.label.localeCompare(b.label, displayLocale));
    return items;
  } catch {
    return ALL_BCP47_LOCALES.map((tag) => ({ tag, label: tag }));
  }
}

export const Route = createFileRoute('/settings')({
  validateSearch: (search: Record<string, unknown>) => ({
    category: typeof search.category === 'string' ? search.category : undefined,
    field: typeof search.field === 'string' ? search.field : undefined,
    q: typeof search.q === 'string' ? search.q : undefined,
  }),
  component: SettingsPage,
});

function SettingsPage() {
  const can = useOrdinaryPermission();
  const configHistory = useConfigHistory();
  const [downloadingDatabaseSnapshot, setDownloadingDatabaseSnapshot] =
    useState(false);
  const downloadingDatabaseSnapshotRef = useRef(false);
  const { locale, effective, setLocale } = useLocale();
  const { timezone, effective: effectiveTz, setTimezone } = useTimezone();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });

  // ConfigEditorSection is memoized; hand it props that only change when the
  // data it reads changes. The query result object itself is rebuilt on every
  // render, so pick the two fields the editor uses.
  const historyData = configHistory.data;
  const historyError = configHistory.isError;
  const editorHistory = useMemo(
    () => ({ data: historyData, isError: historyError }),
    [historyData, historyError],
  );
  const handleEditorNavigate = useCallback(
    (next: { category?: string; field?: string; q?: string }) =>
      navigate({
        search: {
          category: next.category,
          field: next.field,
          q: next.q,
        },
        resetScroll: false,
      }),
    [navigate],
  );

  // The snapshot is a plain download rather than a mutation, so its in-flight
  // state is local. The ref rejects a second click landing in the same tick,
  // before React has re-rendered the Button as disabled.
  const handleDownloadDatabaseSnapshot = async () => {
    if (downloadingDatabaseSnapshotRef.current) return;
    downloadingDatabaseSnapshotRef.current = true;
    setDownloadingDatabaseSnapshot(true);
    try {
      await downloadDatabaseResourcesSnapshot();
    } finally {
      downloadingDatabaseSnapshotRef.current = false;
      setDownloadingDatabaseSnapshot(false);
    }
  };

  return (
    <DocumentFrame title="Settings">
      <ConfigEditorSection
        history={editorHistory}
        category={search.category}
        field={search.field}
        query={search.q}
        onNavigate={handleEditorNavigate}
      />

      <WorkloadIdentitiesSection />

      <OpenAiOrgReportingSection />

      {isPermissionDenied(configHistory.error) ? null : (
        <ConfigHistorySection history={configHistory} collapsible />
      )}

      <Section
        title={
          <span className="inline-flex items-center gap-1.5">
            Localization
            <HelpIcon
              label="Localization info"
              text="Locale and timezone for absolute timestamp display (stored locally in your browser)."
            />
          </span>
        }
      >
        <div>
          <div className="grid max-w-3xl gap-4 md:grid-cols-2">
            <Field label="Locale">
              <Select
                className="max-md:h-10"
                value={locale}
                onChange={setLocale}
                options={[
                  { value: 'auto', label: 'Auto (browser)' },
                  ...getAvailableLocales(effective).map((loc) => ({
                    value: loc.tag,
                    label: loc.label,
                  })),
                ]}
              />
            </Field>
            <Field label="Timezone">
              <Select
                className="max-md:h-10"
                value={timezone}
                onChange={setTimezone}
                options={[
                  { value: 'auto', label: 'Auto (browser)' },
                  ...(Intl.supportedValuesOf
                    ? Intl.supportedValuesOf('timeZone')
                    : FALLBACK_TIMEZONES
                  ).map((tz) => ({ value: tz, label: tz })),
                ]}
              />
            </Field>
          </div>
          <LivePreviewClock locale={effective} timezone={effectiveTz} />
        </div>
      </Section>

      {can('resources:export') ? (
        <Section title="Data & backups">
          <Card className="max-w-3xl">
            <CardBody className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
              <p className="text-body-sm text-text-muted">
                JSON snapshot of upstreams, principals, plugins, and chains.
              </p>
              <Button
                className="shrink-0 max-sm:w-full"
                iconLeft={<Download />}
                loading={downloadingDatabaseSnapshot}
                onClick={handleDownloadDatabaseSnapshot}
              >
                {downloadingDatabaseSnapshot
                  ? 'Downloading...'
                  : 'Download database snapshot'}
              </Button>
            </CardBody>
          </Card>
        </Section>
      ) : null}
    </DocumentFrame>
  );
}

/**
 * Owns the 1 Hz tick so only this line re-renders each second, not the page
 * (and with it the configuration editor).
 */
const LivePreviewClock = memo(function LivePreviewClock({
  locale,
  timezone,
}: {
  locale: string;
  timezone: string;
}) {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = setInterval(() => setNow(new Date()), 1000);
    return () => clearInterval(id);
  }, []);
  return (
    <p className="mt-3 text-body-sm text-text-muted">
      Preview:{' '}
      <span className="text-text tabular-nums">
        {formatAbsolute(now, locale, timezone)}
      </span>
    </p>
  );
});

/** Used when the runtime cannot enumerate IANA zones. */
const FALLBACK_TIMEZONES = [
  'UTC',
  'Asia/Seoul',
  'Asia/Tokyo',
  'Asia/Shanghai',
  'Europe/London',
  'Europe/Berlin',
  'America/New_York',
  'America/Los_Angeles',
];

const HISTORY_LOADING_ROW_IDS = [0, 1, 2, 3] as const;

interface ConfigHistoryQueryResult {
  data?: ConfigHistoryResponse;
  isLoading: boolean;
  isError: boolean;
  isFetching: boolean;
  refetch: () => unknown;
}

function ConfigHistorySection({
  history,
  collapsible = false,
}: {
  history: ConfigHistoryQueryResult;
  collapsible?: boolean;
}) {
  const [open, setOpen] = useState(!collapsible);
  const entries = history.data?.entries ?? [];
  const empty = !history.isError && !history.isLoading && !entries.length;
  const showBody = open || history.isError;
  return (
    <Section
      title="Saved config history"
      subtitle={collapsible ? undefined : 'Last 20 saved revisions'}
      action={
        collapsible ? (
          <Button
            variant="ghost"
            size="sm"
            aria-expanded={showBody}
            iconRight={
              <ChevronDown
                className={cx(
                  'size-3.5 transition-transform',
                  showBody && 'rotate-180',
                )}
              />
            }
            onClick={() => setOpen((v) => !v)}
          >
            {showBody
              ? 'Hide'
              : history.isLoading
                ? 'Show'
                : `Show (${entries.length})`}
          </Button>
        ) : undefined
      }
    >
      {!showBody ? null : (
        <>
          {/* An empty history is a sentence, not a bordered box. */}
          {empty ? (
            <p
              data-testid="config-history-slot"
              className="text-body text-text-muted"
            >
              No saved config history available.
            </p>
          ) : (
            <Card data-testid="config-history-slot">
              {history.isError ? (
                <div
                  role="alert"
                  className="flex flex-col items-center gap-3 px-4 py-6 text-center"
                >
                  <p className="max-w-md text-body text-text-muted">
                    Saved config history could not be loaded. Restart status may
                    be incomplete until this request succeeds.
                  </p>
                  <Button
                    size="sm"
                    loading={history.isFetching}
                    onClick={() => void history.refetch()}
                  >
                    Retry history
                  </Button>
                </div>
              ) : history.isLoading || entries.length ? (
                <Table>
                  <TableHead sticky={false}>
                    <tr>
                      <TableHeadCell className="w-32">Revision</TableHeadCell>
                      <TableHeadCell>Saved</TableHeadCell>
                    </tr>
                  </TableHead>
                  <tbody>
                    {history.isLoading
                      ? HISTORY_LOADING_ROW_IDS.map((id) => (
                          <TableRow key={id} dense aria-hidden="true">
                            <TableCell>
                              <Skeleton className="h-3 w-8" />
                            </TableCell>
                            <TableCell>
                              <Skeleton className="h-3 w-24 max-w-full" />
                            </TableCell>
                          </TableRow>
                        ))
                      : entries.map((entry) => (
                          <TableRow key={entry.revision} dense>
                            <TableCell className="tabular-nums">
                              {entry.revision}
                            </TableCell>
                            <TableCell className="text-text-muted">
                              <RelativeTime
                                ts={new Date(entry.saved_at_unix_secs * 1000)}
                              />
                            </TableCell>
                          </TableRow>
                        ))}
                  </tbody>
                </Table>
              ) : null}
            </Card>
          )}
        </>
      )}
    </Section>
  );
}

async function downloadDatabaseResourcesSnapshot() {
  try {
    await downloadJson(
      '/admin/v1/export',
      `cc-lb-database-resources-${new Date().toISOString().slice(0, 16)}.json`,
    );
    toast.success('Database snapshot downloaded');
  } catch (e) {
    toast.error(`Database snapshot download failed: ${String(e)}`);
  }
}

function WorkloadIdentitiesSection() {
  const navigate = useNavigate();
  const can = useOrdinaryPermission();
  const canCreate = can('upstreams:create');
  const catalogQ = useUpstreamCatalog(true);
  const upstreamsQ = useUpstreams();
  const [exampleOpen, setExampleOpen] = useState(false);
  const runtime = catalogQ?.data?.wif_runtime;
  const identities = runtime?.identities ?? [];
  const boundCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const u of upstreamsQ?.data?.upstreams ?? []) {
      const id = u.wif_config?.identity_id;
      if (id) counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    return counts;
  }, [upstreamsQ?.data]);

  const openAddUpstreamForIdentity = (
    identityId: string,
    compatibleProviders: readonly (
      | 'anthropic'
      | 'openai'
      | 'vertex'
      | 'gemini'
    )[],
  ) => {
    const mapped = Array.from(
      new Set(compatibleProviders.map((p) => (p === 'vertex' ? 'gemini' : p))),
    );
    const singleProvider = mapped.length === 1 ? mapped[0] : undefined;
    void navigate({
      to: '/upstreams',
      search: {
        action: 'new',
        wifIdentity: identityId,
        ...(singleProvider ? { wifProvider: singleProvider } : {}),
      },
    });
  };

  const exampleSnippet = `[upstream_wif]
enabled = true
allow_k8s_token_request = true

[[upstream_wif.identities]]
id = "k8s-prod"
kind = "k8s_token_request"
namespace = "llm-proxy"
service_account = "cc-lb"`;

  return (
    <div id="workload-identities" className="scroll-mt-6">
      <Section
        title="Workload identities"
        titleAddon={
          <HelpIcon
            label="Deployment workload identities"
            text="Declared at deployment time in cc-lb.toml ([[upstream_wif.identities]]) or Helm values and applied on restart. Leave allowed_providers empty to reuse one identity across all compatible providers."
          />
        }
      >
        {isPermissionDenied(catalogQ?.error) ? (
          <PermissionState headingLevel={3} />
        ) : catalogQ?.isError ? (
          <Notice
            tone="danger"
            role="alert"
            action={
              <Button
                size="sm"
                variant="secondary"
                onClick={() => void catalogQ.refetch()}
              >
                Retry
              </Button>
            }
          >
            Could not load deployment workload identities.
          </Notice>
        ) : catalogQ?.isLoading ? (
          <Skeleton className="h-24 w-full" />
        ) : !runtime?.enabled || identities.length === 0 ? (
          <div className="flex flex-col gap-2">
            <p className="text-body text-text-muted">
              {!runtime?.enabled
                ? 'Upstream WIF is disabled in this deployment. Enable [upstream_wif] in cc-lb.toml or Helm and restart.'
                : 'No workload identities configured. Declare [[upstream_wif.identities]] in cc-lb.toml or Helm and restart.'}
            </p>
            <div>
              <button
                type="button"
                aria-expanded={exampleOpen}
                className="inline-flex max-md:min-h-10 items-center gap-1.5 text-caption font-medium text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                onClick={() => setExampleOpen((prev) => !prev)}
              >
                {exampleOpen ? (
                  <ChevronDown className="size-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-3.5" aria-hidden="true" />
                )}
                <span>Example configuration</span>
              </button>
              {exampleOpen ? (
                <pre className="well mt-1.5 overflow-x-auto p-3 font-mono text-caption text-text">
                  {exampleSnippet}
                </pre>
              ) : null}
            </div>
          </div>
        ) : (
          <Card className="overflow-hidden">
            <div className="overflow-x-auto">
              <Table>
                <TableHead sticky={false}>
                  <tr>
                    <TableHeadCell>Identity</TableHeadCell>
                    <TableHeadCell>Source</TableHeadCell>
                    <TableHeadCell>Providers</TableHeadCell>
                    <TableHeadCell className="text-right">
                      Upstreams
                    </TableHeadCell>
                    <TableHeadCell className="text-right">
                      <span className="sr-only">Action</span>
                    </TableHeadCell>
                  </tr>
                </TableHead>
                <tbody>
                  {identities.map((item) => {
                    const targetPool =
                      item.compatible_providers.length > 0
                        ? item.compatible_providers
                        : item.allowed_providers &&
                            item.allowed_providers.length > 0
                          ? item.allowed_providers
                          : [];
                    const providerSummary =
                      targetPool.length > 0
                        ? targetPool.join(', ')
                        : 'All compatible';
                    const count =
                      boundCounts.get(item.id) ?? item.upstream_count ?? 0;

                    return (
                      <TableRow key={item.id} dense>
                        <TableCell className="font-mono text-data font-medium whitespace-nowrap">
                          {item.id}
                        </TableCell>
                        <TableCell>
                          <div className="flex flex-col gap-0.5">
                            <span className="text-body-sm text-text whitespace-nowrap">
                              {item.label}
                            </span>
                            <span className="break-all font-mono text-caption text-text-muted">
                              {item.target_summary}
                            </span>
                          </div>
                        </TableCell>
                        <TableCell>
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="text-caption text-text-muted">
                              {providerSummary}
                            </span>
                            {!item.available ? (
                              <Badge tone="warn">Unavailable</Badge>
                            ) : null}
                            {item.restriction_reason ? (
                              <HelpIcon
                                tone="warn"
                                label={`${item.id} restriction`}
                                text={item.restriction_reason}
                              />
                            ) : null}
                          </div>
                        </TableCell>
                        <TableCell className="text-right tabular-nums">
                          {count > 0 ? (
                            <Link
                              to="/upstreams"
                              search={{ auth: 'wif', q: item.id }}
                              className="text-accent-text underline underline-offset-2 hover:text-text"
                            >
                              {count}
                            </Link>
                          ) : (
                            <span className="text-text-faint">0</span>
                          )}
                        </TableCell>
                        <TableCell className="text-right">
                          <Button
                            size="sm"
                            className="max-md:min-h-10"
                            iconLeft={<Plus className="size-3.5" />}
                            disabled={!canCreate || !item.available}
                            data-testid={`wif-add-upstream-${item.id}`}
                            onClick={() =>
                              openAddUpstreamForIdentity(item.id, targetPool)
                            }
                          >
                            Add upstream
                          </Button>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </tbody>
              </Table>
            </div>
          </Card>
        )}
      </Section>
    </div>
  );
}

function OpenAiOrgReportingSection() {
  const can = useOrdinaryPermission();
  const canRead = can('openai_org_credential:read');
  const canUpdate = can('openai_org_credential:update');
  const credsQ = useOpenAiOrgReportingCredentials(canRead);
  const upsert = useUpsertOpenAiOrgReportingCredential();
  const remove = useDeleteOpenAiOrgReportingCredential();

  const [formOpen, setFormOpen] = useState(false);
  const [orgId, setOrgId] = useState('');
  const [label, setLabel] = useState('');
  const [adminKey, setAdminKey] = useState('');
  const [formError, setFormError] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);

  if (!canRead) return null;

  const entries = credsQ?.data?.credentials ?? [];

  const openEditor = (existingOrgId = '', existingLabel = '') => {
    setOrgId(existingOrgId);
    setLabel(existingLabel);
    setAdminKey('');
    setFormError(null);
    setFormOpen(true);
  };

  const submit = async () => {
    const trimmedOrg = orgId.trim();
    const trimmedKey = adminKey.trim();
    if (!trimmedOrg) {
      setFormError('Enter an OpenAI organization ID (org-...).');
      return;
    }
    if (!trimmedKey) {
      setFormError('Enter an OpenAI organization admin key (sk-admin-...).');
      return;
    }
    setFormError(null);
    try {
      await upsert.mutateAsync({
        orgId: trimmedOrg,
        administrator_key: trimmedKey,
        ...(label.trim() ? { label: label.trim() } : {}),
      });
      toast.success(`Saved reporting key for ${trimmedOrg}`);
      setFormOpen(false);
      setAdminKey('');
    } catch (err) {
      setFormError(
        err instanceof Error
          ? err.message
          : 'Could not save OpenAI reporting credential.',
      );
    }
  };

  const statusBadge = (status: string) => {
    switch (status) {
      case 'configured':
        return <StatusBadge tone="ok" label="Configured" />;
      case 'denied':
        return <StatusBadge tone="danger" label="Denied" />;
      case 'unavailable':
        return <StatusBadge tone="warn" label="Unavailable" />;
      default:
        return <StatusBadge tone="danger" label="Failed" />;
    }
  };

  return (
    <Section
      title="OpenAI organization reporting"
      titleAddon={
        <HelpIcon
          label="About OpenAI organization reporting"
          text="Per-organization OpenAI admin keys (sk-admin-...) used to poll reported usage and costs. Stored encrypted and scoped strictly to upstreams configured with the matching organization ID."
        />
      }
      action={
        canUpdate && !formOpen ? (
          <Button
            size="sm"
            variant="secondary"
            iconLeft={<Plus className="size-3.5" />}
            data-testid="openai-org-cred-add"
            onClick={() => openEditor()}
          >
            Add org key
          </Button>
        ) : undefined
      }
    >
      {isPermissionDenied(credsQ?.error) ? (
        <PermissionState headingLevel={3} />
      ) : credsQ?.isLoading ? (
        <Skeleton className="h-20 w-full max-w-3xl" />
      ) : (
        <div className="flex flex-col gap-3">
          {formOpen && canUpdate ? (
            <Card>
              <CardBody className="flex flex-col gap-3">
                {formError ? (
                  <Notice tone="danger" role="alert">
                    {formError}
                  </Notice>
                ) : null}
                <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                  <Field label="Organization ID">
                    <Input
                      aria-label="OpenAI organization ID"
                      className={INPUT_CLASS}
                      placeholder="org-..."
                      spellCheck={false}
                      value={orgId}
                      disabled={upsert.isPending}
                      onChange={(e) => setOrgId(e.target.value)}
                    />
                  </Field>
                  <Field label="Label (optional)">
                    <Input
                      aria-label="OpenAI organization label"
                      className={INPUT_CLASS}
                      placeholder="Personal"
                      value={label}
                      disabled={upsert.isPending}
                      onChange={(e) => setLabel(e.target.value)}
                    />
                  </Field>
                  <Field label="Admin API key">
                    <Input
                      aria-label="OpenAI organization admin key"
                      type="password"
                      className={INPUT_CLASS}
                      placeholder="sk-admin-..."
                      autoComplete="off"
                      value={adminKey}
                      disabled={upsert.isPending}
                      onChange={(e) => setAdminKey(e.target.value)}
                    />
                  </Field>
                </div>
                <div className="flex justify-end gap-2">
                  <Button
                    size="sm"
                    disabled={upsert.isPending}
                    onClick={() => setFormOpen(false)}
                  >
                    Cancel
                  </Button>
                  <Button
                    size="sm"
                    variant="primary"
                    loading={upsert.isPending}
                    data-testid="openai-org-cred-save"
                    onClick={() => void submit()}
                  >
                    Save key
                  </Button>
                </div>
              </CardBody>
            </Card>
          ) : null}

          {entries.length === 0 ? (
            <p className="text-body text-text-muted">
              No per-organization OpenAI reporting keys configured.
            </p>
          ) : (
            <Card className="overflow-hidden">
              <div className="overflow-x-auto">
                <Table>
                  <TableHead sticky={false}>
                    <tr>
                      <TableHeadCell>Organization</TableHeadCell>
                      <TableHeadCell>Label</TableHeadCell>
                      <TableHeadCell>Key</TableHeadCell>
                      <TableHeadCell>Status</TableHeadCell>
                      <TableHeadCell className="text-right">
                        <span className="sr-only">Actions</span>
                      </TableHeadCell>
                    </tr>
                  </TableHead>
                  <tbody>
                    {entries.map((entry) => (
                      <TableRow key={entry.organization_id} dense>
                        <TableCell className="font-mono text-data whitespace-nowrap">
                          {entry.organization_id}
                        </TableCell>
                        <TableCell>{entry.label || '—'}</TableCell>
                        <TableCell className="font-mono text-data text-text-muted whitespace-nowrap">
                          {entry.redacted_hint}
                        </TableCell>
                        <TableCell>{statusBadge(entry.status)}</TableCell>
                        <TableCell className="text-right whitespace-nowrap">
                          {canUpdate ? (
                            <div className="inline-flex items-center gap-1.5">
                              <Button
                                size="sm"
                                variant="ghost"
                                onClick={() =>
                                  openEditor(
                                    entry.organization_id,
                                    entry.label ?? '',
                                  )
                                }
                              >
                                Replace
                              </Button>
                              <Button
                                size="sm"
                                variant="ghost"
                                iconLeft={<Trash2 className="size-3.5" />}
                                aria-label={`Remove ${entry.organization_id}`}
                                onClick={() =>
                                  setDeleteTarget(entry.organization_id)
                                }
                              >
                                Remove
                              </Button>
                            </div>
                          ) : null}
                        </TableCell>
                      </TableRow>
                    ))}
                  </tbody>
                </Table>
              </div>
            </Card>
          )}
        </div>
      )}

      <ConfirmDialog
        open={deleteTarget !== null}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        title="Remove OpenAI reporting key?"
        description={
          deleteTarget
            ? `Upstreams scoped to ${deleteTarget} will stop polling reported OpenAI usage until a new key is saved.`
            : undefined
        }
        confirmLabel="Remove"
        destructive
        onConfirm={() => {
          const target = deleteTarget;
          if (!target) return;
          void remove
            .mutateAsync(target)
            .then(() => {
              toast.success(`Removed reporting key for ${target}`);
              setDeleteTarget(null);
            })
            .catch((err) => {
              toast.error(
                err instanceof Error
                  ? err.message
                  : 'Could not remove OpenAI reporting key.',
              );
            });
        }}
      />
    </Section>
  );
}
