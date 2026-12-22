import { ChevronDown, Copy, Trash2 } from 'lucide-react';
import { type ReactNode, useId, useState } from 'react';
import type { FederationRule } from '../../../lib/api';
import { structuredRuleClaims } from '../../../lib/federationRuleSummary';
import { useUpstreamNameMap } from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu } from '../../kit/OverflowMenu';
import { Button, cx, ToggleSwitch } from '../../ui/primitives';
import { CopyValue } from './parts';
import {
  capWords,
  durationWords,
  matchesEveryone,
  NAME_SOURCE_WORDS,
  RuleSentence,
} from './ruleWords';
import type { FederationData } from './useFederationData';

/** What each stored condition is called, with the claim it reads. */
const CLAIM_LABELS: Record<string, string> = {
  sub: 'Subject is',
  'sub~': 'Subject starts with',
  email: 'Email address',
  domain: 'Email domain',
  group: 'In group',
  aud: 'Audience',
};

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid gap-x-6 gap-y-0.5 @md:grid-cols-[11rem_minmax(0,1fr)]">
      <dt className="text-body-sm text-text-faint">{label}</dt>
      <dd className="flex min-w-0 flex-col gap-1 text-body-sm text-text">
        {children}
      </dd>
    </div>
  );
}

function RuleDetails({ id, rule }: { id: string; rule: FederationRule }) {
  const upstreamNames = useUpstreamNameMap();
  const claims = structuredRuleClaims(rule);
  const facts = claims.filter(({ isFlag }) => !isFlag);
  const template = rule.jit_template;
  const jit = rule.mapping_mode === 'jit_human';
  const models = template?.allowed_models ?? [];
  const upstreams = template?.allowed_upstreams ?? [];
  const caps = template?.default_limits ?? [];
  return (
    <dl id={id} className="flex flex-col gap-2.5 pt-3 pb-1">
      {facts.length === 0 ? (
        <Fact label="Conditions">None, every valid token matches</Fact>
      ) : (
        facts.map(({ key, value }, index) => {
          const plain = key === 'sub~' ? value.replace(/\*$/, '') : value;
          const label = CLAIM_LABELS[key] ?? `Claim ${key}`;
          return (
            <Fact
              key={index}
              label={
                facts[index - 1]?.key === key
                  ? `or ${label.toLowerCase()}`
                  : label
              }
            >
              <CopyValue
                value={key === 'domain' ? plain.replace(/^@/, '') : plain}
                label={`${label.toLowerCase()} ${plain}`}
              />
            </Fact>
          );
        })
      )}
      {rule.match_claims.email || rule.match_claims.email_domain ? (
        <Fact label="Unverified email">
          {rule.match_claims.allow_unverified_email ? 'Accepted' : 'Refused'}
        </Fact>
      ) : null}
      {rule.match_claims.allow_fallback_subject ? (
        <Fact label="Fallback subject">Accepted</Fact>
      ) : null}
      {jit ? (
        <>
          <Fact label="Names principals by">
            {NAME_SOURCE_WORDS[template?.name_source ?? 'email']}
            {template?.name_prefix ? `, prefix ${template.name_prefix}` : ''}
          </Fact>
          <Fact label="Models">{models.join(', ') || 'Any'}</Fact>
          <Fact label="Upstreams">
            {upstreams
              .map((upstream) => upstreamNames.get(upstream) ?? upstream)
              .join(', ') || 'Any'}
          </Fact>
          <Fact label="Caps">
            {caps.map((cap) => capWords(cap)).join(', ') || 'None'}
          </Fact>
        </>
      ) : null}
      <Fact label="Token lasts">{durationWords(rule.token_ttl_secs)}</Fact>
      <Fact label="Rule ID">
        <CopyValue value={rule.id} label="rule ID" />
      </Fact>
      <Fact label="Revision">
        {rule.revision}
        {rule.seeded_by_config ? ', first created from cc-lb.toml' : ''}
      </Fact>
    </dl>
  );
}

function RuleRow({
  rule,
  data,
  canEdit,
  onEdit,
  onSwitch,
  onDelete,
}: {
  rule: FederationRule;
  data: FederationData;
  canEdit: boolean;
  onEdit: () => void;
  onSwitch: () => void;
  onDelete: () => void;
}) {
  const [open, setOpen] = useState(false);
  const detailsId = useId();
  const nameId = useId();
  const { copy } = useCopyButton();
  const warnings = [
    matchesEveryone(rule.match_claims) ? 'Lets in every valid token' : null,
    rule.match_claims.allow_unverified_email
      ? 'Accepts unverified email'
      : null,
  ].filter(Boolean);
  const caps = rule.jit_template?.default_limits ?? [];
  const limits = [
    ...(rule.jit_template?.allowed_models.length ? ['limited models'] : []),
    ...(rule.jit_template?.allowed_upstreams.length
      ? ['limited upstreams']
      : []),
    ...(caps.length === 1 && caps[0]
      ? [`capped at ${capWords(caps[0])}`]
      : caps.length > 1
        ? [`${caps.length} caps`]
        : []),
  ].join(', ');
  return (
    <li className="border-b border-border-row py-3 first:border-t">
      <div className="flex flex-wrap items-start gap-x-6 gap-y-1">
        <div className="min-w-0 flex-1 basis-72">
          <RuleSentence
            claims={rule.match_claims}
            mode={rule.mapping_mode}
            targetId={rule.target_principal_id}
            targetName={
              rule.target_principal_id
                ? data.principalNames.get(rule.target_principal_id)
                : undefined
            }
            targetMissing={data.principalsQuery.data !== undefined}
            linkTarget
            template={rule.jit_template}
            ttlSecs={rule.token_ttl_secs}
            className={rule.enabled ? undefined : 'text-text-muted'}
          />
          <p className="mt-1 text-body-sm text-text-faint">
            <span id={nameId} className="[overflow-wrap:anywhere]">
              {rule.name}
            </span>
            {limits ? `, ${limits}` : null}
            {warnings.length > 0 ? (
              <span className="font-medium text-warn-text">
                {`. ${warnings.join('. ')}`}
              </span>
            ) : null}
          </p>
        </div>
        <div className="-my-1.5 flex shrink-0 items-center gap-1 lg:my-0">
          <ToggleSwitch
            variant="compact"
            role="switch"
            aria-label={`Rule ${rule.name}`}
            checked={rule.enabled}
            disabled={!canEdit}
            onChange={onSwitch}
          />
          <Button
            variant="ghost"
            aria-label={`Edit rule ${rule.name}`}
            disabled={!canEdit}
            onClick={onEdit}
          >
            Edit
          </Button>
          <Button
            variant="ghost"
            aria-label={`Details of rule ${rule.name}`}
            aria-expanded={open}
            aria-controls={open ? detailsId : undefined}
            onClick={() => setOpen((shown) => !shown)}
            iconRight={
              <ChevronDown
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'transition-transform motion-reduce:transition-none',
                  open && 'rotate-180',
                )}
              />
            }
          >
            Details
          </Button>
          <OverflowMenu
            label={`More actions for rule ${rule.name}`}
            className="!bg-transparent hover:!bg-raise-2"
            items={[
              {
                id: 'copy',
                label: 'Copy rule ID',
                icon: <Copy />,
                onSelect: () => void copy(rule.id, 'Rule ID'),
              },
              {
                id: 'delete',
                label: 'Delete rule',
                icon: <Trash2 />,
                tone: 'danger',
                disabledReason: canEdit
                  ? undefined
                  : 'Your role cannot change rules',
                onSelect: onDelete,
              },
            ]}
          />
        </div>
      </div>
      {open ? <RuleDetails id={detailsId} rule={rule} /> : null}
    </li>
  );
}

export function RuleList({
  rules,
  data,
  canEdit,
  onEdit,
  onSwitch,
  onDelete,
}: {
  rules: readonly FederationRule[];
  data: FederationData;
  canEdit: boolean;
  onEdit: (rule: FederationRule) => void;
  onSwitch: (rule: FederationRule) => void;
  onDelete: (rule: FederationRule) => void;
}) {
  return (
    <ul className="@container flex flex-col">
      {rules.map((rule) => (
        <RuleRow
          key={rule.id}
          rule={rule}
          data={data}
          canEdit={canEdit}
          onEdit={() => onEdit(rule)}
          onSwitch={() => onSwitch(rule)}
          onDelete={() => onDelete(rule)}
        />
      ))}
    </ul>
  );
}
