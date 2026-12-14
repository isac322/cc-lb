import { ChevronRight } from 'lucide-react';
import type { ReactNode } from 'react';
import { eventTime } from '../../lib/api';
import { httpStatusTextClass } from '../../lib/format';
import { formatAbsolute, useLocale, useTimezone } from '../../lib/locale';
import { HelpIcon } from '../ui/HelpIcon';
import { cx, Drawer } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import {
  AUDIT_CATEGORY_LABEL,
  type AuditEntryLike,
  auditActorLabel,
  auditCategory,
  auditTarget,
  cleanAuditPayload,
  humanizeAuditAction,
  type NameMaps,
  parseAuditAction,
  readableValue,
} from './auditEntry';

const SECTION_TITLE_CLASS = 'text-title-card text-text';

// A value that is nothing but an opaque id or hash (no resolved name).
const RAW_ID =
  /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{16,})$/i;

/**
 * Recorded values render in sans once they read as names or prose; mono is
 * kept only for what is still a raw id, hash or JSON.
 */
function RecordedValue({ text, raw }: { text: string; raw: boolean }) {
  return raw || RAW_ID.test(text) ? (
    <span className="font-mono text-data break-all">{text}</span>
  ) : (
    <span>{text}</span>
  );
}

function DetailRow({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  // Phones stack the label over its value so the value gets the full width;
  // from `sm` the label takes a fixed 8rem column beside it.
  return (
    <div className="grid grid-cols-1 gap-0.5 py-2 sm:grid-cols-[8rem_minmax(0,1fr)] sm:items-baseline sm:gap-3">
      <dt className="text-label text-text-faint">{label}</dt>
      <dd className="min-w-0 break-words text-text">{children}</dd>
    </div>
  );
}

export function AuditEntryDrawer({
  entry,
  maps,
  onClose,
}: {
  entry: AuditEntryLike | null;
  maps: NameMaps;
  onClose: () => void;
}) {
  const { effective: locale } = useLocale();
  const { effective: timezone } = useTimezone();
  const parsed = entry ? parseAuditAction(entry) : null;
  const target = entry && parsed ? auditTarget(entry, parsed, maps) : null;
  const date = entry ? eventTime(entry) : null;
  const payloadEntries = Object.entries(entry?.payload ?? {});
  const recordsFieldNames = parsed?.params.some(
    ([key]) => key === 'fields' || key === 'slots',
  );

  return (
    <Drawer
      open={entry != null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      width="lg"
      title={parsed?.name ? humanizeAuditAction(parsed.name) : 'Audit entry'}
      description={
        parsed?.name ? (
          <span className="font-mono text-data break-all">{parsed.name}</span>
        ) : undefined
      }
    >
      {entry && parsed ? (
        <div className="flex flex-col gap-6 p-4 text-body">
          <section aria-labelledby="audit-summary-heading">
            <h3 id="audit-summary-heading" className={SECTION_TITLE_CLASS}>
              Summary
            </h3>
            <dl className="mt-2 divide-y divide-row">
              <DetailRow label="When">
                {date ? (
                  <>
                    {formatAbsolute(date, locale, timezone)}{' '}
                    <span className="text-text-faint">
                      (<RelativeTime ts={date} />)
                    </span>
                  </>
                ) : (
                  '—'
                )}
              </DetailRow>
              <DetailRow label="Type">
                {AUDIT_CATEGORY_LABEL[auditCategory(parsed.name)]}
              </DetailRow>
              <DetailRow label="Target">
                {target ? (
                  <>
                    <span className="text-text-faint">{target.kind} </span>
                    {target.name}
                    {target.resolved &&
                    target.id &&
                    target.id !== target.name ? (
                      <span className="block font-mono text-data text-text-faint">
                        {target.id}
                      </span>
                    ) : null}
                  </>
                ) : (
                  '—'
                )}
              </DetailRow>
              <DetailRow label="Actor">
                {auditActorLabel(entry)}
                {entry.actor_kind ? (
                  <span className="text-text-faint">
                    {' · '}
                    {entry.actor_kind.replaceAll('_', ' ')}
                  </span>
                ) : null}
              </DetailRow>
              <DetailRow label="Route">
                <span className="font-mono text-data">
                  {entry.route || '—'}
                </span>
              </DetailRow>
              <DetailRow label="Status">
                {entry.admin_action === 'shadow_would_deny' ? (
                  <span className="text-text-muted">
                    Allowed in shadow mode; recorded before the response
                  </span>
                ) : (
                  <span
                    className={cx(
                      'tabular-nums',
                      httpStatusTextClass(entry.status),
                    )}
                  >
                    {entry.status}
                  </span>
                )}
              </DetailRow>
              <DetailRow label="Entry ID">
                <span className="font-mono text-data">{entry.request_id}</span>
              </DetailRow>
            </dl>
          </section>

          {parsed.params.length > 0 || payloadEntries.length > 0 ? (
            <section aria-labelledby="audit-change-heading">
              <h3
                id="audit-change-heading"
                className={cx(
                  SECTION_TITLE_CLASS,
                  'inline-flex items-center gap-1.5',
                )}
              >
                <span>Recorded details</span>
                {recordsFieldNames ? (
                  <HelpIcon
                    label="Recorded details scope"
                    text="This entry records which fields changed, not their previous or new values."
                  />
                ) : null}
              </h3>
              <dl className="mt-2 divide-y divide-row">
                {parsed.params.map(([key, value]) => (
                  <DetailRow key={`param-${key}`} label={key}>
                    <RecordedValue
                      raw={false}
                      text={
                        key === 'fields' || key === 'slots'
                          ? value.split(',').join(', ')
                          : readableValue(value, maps)
                      }
                    />
                  </DetailRow>
                ))}
                {payloadEntries.map(([key, value]) => (
                  <DetailRow key={`payload-${key}`} label={key}>
                    <RecordedValue
                      raw={typeof value !== 'string'}
                      text={
                        typeof value === 'string'
                          ? readableValue(value, maps)
                          : JSON.stringify(value)
                      }
                    />
                  </DetailRow>
                ))}
              </dl>
            </section>
          ) : null}

          <details className="group border-t border-row pt-4">
            <summary className="flex list-none flex-wrap items-center gap-x-1.5 rounded-sm text-label text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1 max-sm:min-h-11 sm:w-fit [&::-webkit-details-marker]:hidden">
              <ChevronRight
                className="size-3 shrink-0 transition-transform duration-200 group-open:rotate-90 motion-reduce:transition-none"
                strokeWidth={1.75}
                aria-hidden="true"
              />
              <span>Raw entry</span>
            </summary>
            <p className="mt-2 text-caption text-text-faint">
              Sensitive keys are stripped server-side.
            </p>
            <pre className="well mt-2 overflow-x-auto p-3 font-mono text-data leading-relaxed text-text-muted">
              {JSON.stringify(cleanAuditPayload(entry), null, 2)}
            </pre>
          </details>
        </div>
      ) : null}
    </Drawer>
  );
}
