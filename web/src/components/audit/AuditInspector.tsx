import { Link, type LinkProps } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { type AuditEntry, eventTime, REMEDIATION_CODES } from '../../lib/api';
import { useNumbers } from '../../lib/numbers';
import { CodeBlock, CopyField } from '../kit/CopyField';
import { InspectorGroup } from '../kit/Inspector';
import { Button, cx } from '../ui/primitives';
import { apiKeyRemediationMessage } from '../upstreams/connect/apiKeyCopy';
import { AuditSentence } from './AuditSentence';
import {
  AUDIT_CATEGORY_LABEL,
  AUDIT_TARGET_NOUN,
  type AuditTarget,
  auditActorKind,
  auditActorLabel,
  auditPayload,
  cleanAuditPayload,
  type NameMaps,
  type ParsedAction,
  readableValue,
} from './auditEntry';
import {
  auditOutcome,
  auditSentence,
  fieldLabel,
  slotsText,
} from './auditSentence';

/** One loaded entry with everything the page derives from it once. */
export interface AuditRow {
  key: string;
  entry: AuditEntry;
  parsed: ParsedAction;
  targets: AuditTarget[];
}

const LINK_CLASS =
  'touch-target inline-block max-w-full rounded-xs font-medium text-text underline decoration-subtle-strong underline-offset-4 hover:decoration-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** Entries shown per side of "Same object". */
const HISTORY_SHOWN = 3;

/** Where a target lives, while it still exists. */
function targetPage(target: AuditTarget, maps: NameMaps): LinkProps | null {
  const { id, kind } = target;
  if (!id) return null;
  switch (kind) {
    case 'principal':
      return maps.principals.has(id)
        ? { to: '/principals', search: { selectedId: id } }
        : null;
    case 'upstream':
      return maps.upstreams.has(id)
        ? { to: '/upstreams', search: { selectedId: id } }
        : null;
    case 'plugin':
      return maps.plugins?.has(id)
        ? {
            to: '/plugins',
            search: { plugin: id, action: undefined, tab: undefined },
          }
        : null;
    case 'actor':
      return maps.actors?.has(id)
        ? { to: '/access', search: { person: id } }
        : null;
    case 'role':
      return maps.roles?.has(id)
        ? { to: '/access', search: { tab: 'roles', role: id } }
        : null;
    case 'issuer':
      return maps.issuers?.has(id)
        ? { to: '/federation', search: { selectedId: id } }
        : null;
    case 'rule':
      return { to: '/federation' };
    case 'settings':
      return { to: '/settings' };
  }
}

/** The target's name, linked to its page while the object still exists. */
function TargetLink({ target, maps }: { target: AuditTarget; maps: NameMaps }) {
  const page = targetPage(target, maps);
  const name = (
    <span className={cx(!target.resolved && 'font-mono text-data')}>
      {target.name}
    </span>
  );
  return page ? (
    <Link {...page} className={LINK_CLASS}>
      {name}
    </Link>
  ) : (
    name
  );
}

function Row({ label, children }: { label: ReactNode; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-4 py-1.5">
      <dt className="text-text-muted">{label}</dt>
      <dd className="min-w-0 text-text wrap-anywhere">{children}</dd>
    </div>
  );
}

const DETAIL_LABEL: Record<string, string> = {
  allowed_models: 'Allowed models',
  after: 'After',
  before: 'Before',
  expires: 'Sign-in expires',
  expires_at_unix_secs: 'Sign-in expires',
  fields: 'Changed fields',
  fields_changed: 'Changed fields',
  key_hint: 'Key ending',
  kind: 'Kind',
  saved_at_unix_secs: 'Saved at',
  sha256: 'SHA-256',
  size: 'Size',
  slots: 'Plugin kinds',
};

function detailLabel(key: string): string {
  const known = DETAIL_LABEL[key];
  if (known) return known;
  const words = key.replaceAll('_', ' ').replace(/\bid\b/, 'ID');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** What a saved key's check found, as it stood when the entry was made. */
function keyCheckText(code: string): string {
  if (code === 'usage_never_checked') {
    return 'The key was saved without a check.';
  }
  const known = REMEDIATION_CODES.find((item) => item === code);
  return apiKeyRemediationMessage(known) ?? code.replaceAll('_', ' ');
}

/** Values worth reading; every other one waits under Technical details. */
const PLAIN_KEYS = new Set([
  'expires',
  'expires_at_unix_secs',
  'fields',
  'fields_changed',
  'key_hint',
  'plaintext_exposed',
  'remediation',
  'size',
  'slots',
]);

interface Detail {
  key: string;
  label: string;
  text: string;
  mono: boolean;
  technical: boolean;
}

/** The recorded values that the sentence and the fields above do not hold. */
function useRecordedDetails(row: AuditRow | null, maps: NameMaps): Detail[] {
  const { momentLabel, bytesHuman } = useNumbers();
  if (!row) return [];
  const { entry, parsed, targets } = row;
  const known = new Set(targets.flatMap((target) => [target.id, target.name]));
  const values = new Map<string, unknown>(parsed.params);
  for (const [key, value] of Object.entries(auditPayload(entry))) {
    values.set(key, value);
  }
  if (values.has('fields_changed')) values.delete('fields');
  const details: Detail[] = [];
  const push = (detail: Omit<Detail, 'technical'>) =>
    details.push({ ...detail, technical: !PLAIN_KEYS.has(detail.key) });
  for (const [key, value] of values) {
    if (value == null || value === '' || value === 'none') continue;
    if (Array.isArray(value) && value.length === 0) continue;
    if (typeof value === 'string' && known.has(value)) continue;
    // An integer past 2^53 lost its digits in JSON parsing (an unbounded
    // `until` is u64::MAX), so showing it would misstate it.
    if (typeof value === 'number' && value > Number.MAX_SAFE_INTEGER) continue;
    const label = detailLabel(key);
    if (key === 'plaintext_exposed') {
      if (value === true) {
        push({
          key,
          label: 'Secret',
          text: 'Shown once to the issuer',
          mono: false,
        });
      }
    } else if (key === 'fields' || key === 'fields_changed') {
      const names = Array.isArray(value) ? value : String(value).split(',');
      push({
        key,
        label,
        text: names.map((name) => fieldLabel(String(name))).join(', '),
        mono: false,
      });
    } else if (key === 'remediation') {
      const codes = Array.isArray(value) ? value : String(value).split(',');
      push({
        key,
        label: 'Key check',
        text: codes.map((code) => keyCheckText(String(code))).join(' '),
        mono: false,
      });
    } else if (key === 'slots') {
      push({
        key,
        label,
        text: slotsText(String(value).split(',')),
        mono: false,
      });
    } else if (key === 'key_hint') {
      push({
        key,
        label,
        text: String(value).replace(/^.*\.\.\./, ''),
        mono: true,
      });
    } else if (/^expires$|_unix_secs$/.test(key) && Number(value) > 0) {
      push({
        key,
        label,
        text: momentLabel(Number(value)),
        mono: false,
      });
    } else if (key === 'size' && Number(value) > 0) {
      push({
        key,
        label,
        text: bytesHuman(Number(value)),
        mono: false,
      });
    } else if (typeof value === 'boolean') {
      push({ key, label, text: value ? 'Yes' : 'No', mono: false });
    } else if (typeof value === 'object') {
      const plain =
        Array.isArray(value) && value.every((item) => typeof item === 'string');
      push({
        key,
        label,
        text: plain
          ? value.map((item) => readableValue(item, maps)).join(', ')
          : readableValue(JSON.stringify(value), maps),
        mono: !plain,
      });
    } else {
      const text = readableValue(String(value), maps);
      push({
        key,
        label,
        text,
        mono: /^[0-9a-f-]{16,}$|^sha256:/i.test(text),
      });
    }
  }
  return details;
}

function HistoryList({
  label,
  rows,
  maps,
  onSelect,
}: {
  label: string;
  rows: readonly AuditRow[];
  maps: NameMaps;
  onSelect: (key: string) => void;
}) {
  const { momentLabel } = useNumbers();
  if (rows.length === 0) return null;
  return (
    <div>
      <h4 className="text-caption text-text-faint">{label}</h4>
      <ul className="-mx-2 mt-1">
        {rows.map((row) => (
          <li key={row.key}>
            <button
              type="button"
              onClick={() => onSelect(row.key)}
              className="flex min-h-11 w-full flex-col justify-center rounded-sm px-2 py-1.5 text-left hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
            >
              <span className="text-body text-text-muted">
                <AuditSentence
                  parts={auditSentence(row.entry, row.parsed, maps)}
                />
              </span>
              <span className="text-body-sm tabular-nums text-text-faint">
                {momentLabel(rowSeconds(row))}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Unix seconds of an entry, or null when the server did not record one. */
export function rowSeconds(row: AuditRow): number | null {
  const time = eventTime(row.entry);
  return time ? time.getTime() / 1000 : null;
}

function sameTarget(a: AuditTarget, b: AuditTarget): boolean {
  return a.kind === b.kind && a.id !== null && a.id === b.id;
}

/** Everything one entry records, with the raw entry one click away. */
export function AuditInspectorContent({
  row,
  rows,
  maps,
  onSelect,
  onFilterTarget,
  onFilterActor,
}: {
  row: AuditRow;
  /** The loaded entries, newest first: the history is taken from these. */
  rows: readonly AuditRow[];
  maps: NameMaps;
  onSelect: (key: string) => void;
  /** Left out for a target that the page already filters by. */
  onFilterTarget?: (target: AuditTarget) => void;
  onFilterActor?: () => void;
}) {
  const { clockTime, dayLabel, ago } = useNumbers();
  const recorded = useRecordedDetails(row, maps);
  const details = recorded.filter((item) => !item.technical);
  const technical = recorded.filter((item) => item.technical);
  const { entry, parsed, targets } = row;
  const seconds = rowSeconds(row);
  const outcome = auditOutcome(entry);
  const kind = auditActorKind(entry);
  const recordsFields = details.some((item) => item.label === 'Changed fields');

  const subject = targets.find((target) => target.id !== null);
  const at = rows.findIndex((other) => other.key === row.key);
  const history = subject
    ? rows
        .map((other, index) => ({ other, index }))
        .filter(
          ({ other, index }) =>
            index !== at &&
            other.targets.some((target) => sameTarget(target, subject)),
        )
    : [];
  const later = history
    .filter(({ index }) => index < at)
    .slice(-HISTORY_SHOWN)
    .map(({ other }) => other);
  const earlier = history
    .filter(({ index }) => index > at)
    .slice(0, HISTORY_SHOWN)
    .map(({ other }) => other);
  const subjectName = subject
    ? subject.kind === 'settings'
      ? 'settings'
      : `this ${AUDIT_TARGET_NOUN[subject.kind]}`
    : '';

  return (
    <div className="flex flex-col gap-4 text-body">
      <p className="text-text-muted">
        <AuditSentence parts={auditSentence(entry, parsed, maps)} />
      </p>

      <dl>
        <Row label="When">
          {seconds === null ? (
            'Not recorded'
          ) : (
            <>
              {dayLabel(seconds)}, {clockTime(seconds, { seconds: true })}
              <span className="ml-2 text-text-faint">
                {ago(Date.now() / 1000 - seconds)}
              </span>
            </>
          )}
        </Row>
        <Row label="Changed by">
          {auditActorLabel(entry)}
          {kind ? <span className="ml-2 text-text-faint">{kind}</span> : null}
        </Row>
        {targets.length > 0 ? (
          <Row label="Affects">
            <ul className="flex flex-col gap-1 max-lg:gap-6">
              {targets.map((target) => (
                <li key={`${target.kind}:${target.id ?? target.name}`}>
                  <TargetLink target={target} maps={maps} />
                  {target.kind === 'settings' ? null : (
                    <span className="ml-2 text-text-faint">
                      {AUDIT_TARGET_NOUN[target.kind]}
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </Row>
        ) : null}
        <Row label="Type">{AUDIT_CATEGORY_LABEL[entry.category]}</Row>
        <Row label="Result">
          {entry.admin_action === 'shadow_would_deny' ? (
            'Allowed, because permissions are not enforced yet. Recorded before the response.'
          ) : (
            <>
              <span
                className={cx(outcome?.tone === 'bad' && 'text-danger-text')}
              >
                {outcome?.text ?? 'Done'}
              </span>
              <span className="ml-2 tabular-nums text-text-faint">
                {entry.status}
              </span>
            </>
          )}
        </Row>
        {details.map((item) => (
          <Row key={item.key} label={item.label}>
            <span className={cx(item.mono && 'font-mono text-data')}>
              {item.text}
            </span>
          </Row>
        ))}
      </dl>
      {recordsFields ? (
        <p className="-mt-2 text-body-sm text-text-faint">
          The entry records which fields changed, not their old or new values.
        </p>
      ) : null}

      {(subject && onFilterTarget) || onFilterActor ? (
        <div className="-ml-3 flex flex-wrap gap-x-1">
          {subject && onFilterTarget ? (
            <Button
              variant="ghost"
              className="!text-accent-text"
              onClick={() => onFilterTarget(subject)}
            >
              All entries for {subjectName}
            </Button>
          ) : null}
          {onFilterActor ? (
            <Button
              variant="ghost"
              className="!text-accent-text"
              onClick={onFilterActor}
            >
              All by the same author
            </Button>
          ) : null}
        </div>
      ) : null}

      <div className="border-t border-subtle">
        {subject ? (
          <InspectorGroup
            title="Same object"
            summary={
              history.length === 0
                ? 'No other loaded entry'
                : `${history.length} other loaded ${history.length === 1 ? 'entry' : 'entries'}`
            }
            defaultOpen={history.length > 0}
          >
            {history.length === 0 ? (
              <p className="text-text-muted">
                None of the {rows.length} loaded entries touch {subjectName}{' '}
                too.
              </p>
            ) : (
              <div className="flex flex-col gap-3">
                <HistoryList
                  label="Later"
                  rows={later}
                  maps={maps}
                  onSelect={onSelect}
                />
                <HistoryList
                  label="Earlier"
                  rows={earlier}
                  maps={maps}
                  onSelect={onSelect}
                />
              </div>
            )}
          </InspectorGroup>
        ) : null}
        <InspectorGroup title="Technical details" summary={parsed.name}>
          <div className="flex flex-col gap-3">
            {technical.length > 0 ? (
              <dl>
                {technical.map((item) => (
                  <Row key={item.key} label={item.label}>
                    <span className={cx(item.mono && 'font-mono text-data')}>
                      {item.text}
                    </span>
                  </Row>
                ))}
              </dl>
            ) : null}
            <CopyField label="Action" value={parsed.name || 'Not recorded'} />
            <CopyField label="Admin route" value={entry.route || 'None'} />
            <CopyField label="Entry ID" value={entry.request_id} />
            {subject?.id && subject.kind !== 'settings' ? (
              <CopyField
                label={`${AUDIT_TARGET_NOUN[subject.kind].charAt(0).toUpperCase()}${AUDIT_TARGET_NOUN[subject.kind].slice(1)} ID`}
                value={subject.id}
              />
            ) : null}
          </div>
        </InspectorGroup>
        <InspectorGroup title="Raw entry" summary="JSON">
          <CodeBlock
            label="Raw entry"
            code={JSON.stringify(cleanAuditPayload(entry), null, 2)}
            wrap
            maxLines={24}
          />
          <p className="mt-2 text-body-sm text-text-faint">
            The server removes sensitive values before it stores an entry.
          </p>
        </InspectorGroup>
      </div>
    </div>
  );
}
