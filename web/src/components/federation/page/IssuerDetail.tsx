import { Link } from '@tanstack/react-router';
import {
  Copy,
  History,
  Link2,
  Pencil,
  Plus,
  Power,
  Trash2,
} from 'lucide-react';
import { type FederationIssuer, isPermissionDenied } from '../../../lib/api';
import { auditLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { useFederationConnect } from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu } from '../../kit/OverflowMenu';
import { type StatusPart, StatusSentence } from '../../kit/StatusSentence';
import {
  DetailHeader,
  DetailPane,
  DetailRow,
  DetailRows,
  DetailSection,
} from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import {
  Button,
  EmptyState,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../../ui/primitives';
import { ConnectChoice } from './ConnectChoice';
import type { EditorRequest } from './FederationPage';
import { IdentityTable } from './IdentityTable';
import { CopyValue } from './parts';
import { ADD_RULE_ID, type RiskyAction } from './RiskDialogs';
import { RuleList } from './RuleList';
import { countOf } from './ruleWords';
import type { FederationData } from './useFederationData';

export function SectionSkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col">
      {[0, 1].map((row) => (
        <div
          key={row}
          className="flex h-16 flex-col justify-center gap-2 border-b border-border-row"
        >
          <Skeleton className="h-4 w-3/5" />
          <Skeleton className="h-3 w-1/4" />
        </div>
      ))}
    </div>
  );
}

function statusOf(
  issuer: FederationIssuer,
  data: FederationData,
  canEdit: boolean,
): StatusPart[] {
  const rules = data.rulesByIssuer?.get(issuer.id) ?? [];
  const active = rules.filter((rule) => rule.enabled).length;
  const parts: StatusPart[] = [];
  if (!issuer.enabled) {
    return canEdit ? [] : [{ text: 'View only' }];
  }
  if (data.rulesByIssuer && active === 0) {
    parts.push({
      text:
        rules.length === 0
          ? 'Nobody can sign in: it has no rule.'
          : 'Nobody can sign in: all its rules are off.',
      tone: 'warn',
    });
  }
  if (!canEdit) parts.push({ text: 'View only' });
  return parts;
}

export function IssuerDetail({
  issuer,
  data,
  canEditIssuers,
  canEditRules,
  canUnlink,
  onBack,
  onEdit,
  onRisk,
}: {
  issuer: FederationIssuer;
  data: FederationData;
  canEditIssuers: boolean;
  canEditRules: boolean;
  canUnlink: boolean;
  onBack: () => void;
  onEdit: (request: EditorRequest) => void;
  onRisk: (action: RiskyAction) => void;
}) {
  const { copy } = useCopyButton();
  const { momentLabel, exact, context } = useNumbers();
  const connect = useFederationConnect().data;
  // Connect would open on another provider.
  const inConnect =
    issuer.enabled && !connect?.hidden_issuer_ids.includes(issuer.id);
  const { rulesQuery, identitiesQuery } = data;
  const rules = data.rulesByIssuer?.get(issuer.id) ?? [];
  const identities = data.identitiesByIssuer?.get(issuer.id) ?? [];
  const status = statusOf(issuer, data, canEditIssuers);
  const ruleNames = new Map(rules.map((rule) => [rule.id, rule.name]));
  const editReason = canEditIssuers
    ? undefined
    : 'Your role cannot change identity providers';
  const edit = () => onEdit({ kind: 'issuer', issuerId: issuer.id });
  const addRule = () =>
    onEdit({ kind: 'rule', issuerId: issuer.id, ruleId: null });
  const addRuleButton = (
    <Button
      id={ADD_RULE_ID}
      iconLeft={<Plus strokeWidth={1.75} />}
      disabled={!canEditRules}
      onClick={addRule}
    >
      Add rule
    </Button>
  );
  return (
    <DetailPane
      data-testid="federation-detail-scroll"
      header={
        <DetailHeader
          backLabel="All identity providers"
          onBack={onBack}
          title={issuer.name}
          titleId="federation-detail-title"
          id={issuer.id}
          idLabel="Identity provider ID"
          enabled={issuer.enabled}
          enabledDisabled={!canEditIssuers}
          switchLabel={`Sign-in through ${issuer.name}`}
          onEnabledChange={() =>
            onRisk({ kind: 'switch-issuer', id: issuer.id })
          }
          statusSentence={
            status.length > 0 ? <StatusSentence parts={status} /> : undefined
          }
          menu={
            <OverflowMenu
              label={`More actions for ${issuer.name}`}
              items={[
                {
                  id: 'edit',
                  label: 'Edit settings',
                  icon: <Pencil />,
                  disabledReason: editReason,
                  onSelect: edit,
                },
                {
                  id: 'copy-url',
                  label: 'Copy issuer URL',
                  icon: <Link2 />,
                  description: issuer.issuer_url,
                  onSelect: () => void copy(issuer.issuer_url, 'Issuer URL'),
                },
                {
                  id: 'copy-id',
                  label: 'Copy ID',
                  icon: <Copy />,
                  description: issuer.id,
                  onSelect: () => void copy(issuer.id, 'Identity provider ID'),
                },
                {
                  id: 'audit',
                  label: 'Open in Audit',
                  icon: <History />,
                  to: auditLink({ kind: 'issuer', id: issuer.id }),
                },
                {
                  id: 'power',
                  label: issuer.enabled ? 'Turn off' : 'Turn on',
                  icon: <Power />,
                  disabledReason: editReason,
                  onSelect: () =>
                    onRisk({ kind: 'switch-issuer', id: issuer.id }),
                },
                {
                  id: 'delete',
                  label: 'Delete',
                  icon: <Trash2 />,
                  tone: 'danger',
                  // The server refuses to delete a provider that has rules.
                  disabledReason:
                    editReason ??
                    (rules.length > 0
                      ? `Delete its ${countOf(rules.length, 'rule', context)} first`
                      : undefined),
                  onSelect: () =>
                    onRisk({ kind: 'delete-issuer', id: issuer.id }),
                },
              ]}
            />
          }
        />
      }
    >
      <DetailSection
        title="Rules"
        action={
          !isPermissionDenied(rulesQuery.error) &&
          (!data.rulesByIssuer || rules.length > 0)
            ? addRuleButton
            : undefined
        }
      >
        {isPermissionDenied(rulesQuery.error) ? (
          <PermissionState headingLevel={4} />
        ) : rulesQuery.isError ? (
          <LoadFailure
            what="the rules"
            error={rulesQuery.error}
            onRetry={rulesQuery.refetch}
            retrying={rulesQuery.isFetching}
          />
        ) : null}
        {rulesQuery.isError ? null : !data.rulesByIssuer ? (
          <SectionSkeleton label="Loading rules" />
        ) : rules.length === 0 ? (
          <EmptyState
            headingLevel={4}
            title="No rules yet"
            description="Every sign-in is refused until you add one."
            action={addRuleButton}
          />
        ) : (
          <RuleList
            rules={rules}
            data={data}
            canEdit={canEditRules}
            onEdit={(rule) =>
              onEdit({ kind: 'rule', issuerId: issuer.id, ruleId: rule.id })
            }
            onSwitch={(rule) => onRisk({ kind: 'switch-rule', id: rule.id })}
            onDelete={(rule) => onRisk({ kind: 'delete-rule', id: rule.id })}
          />
        )}
      </DetailSection>

      <ConnectChoice issuer={issuer} canEdit={canEditIssuers} />

      <DetailSection
        title="People and workloads that signed in"
        description={
          data.identitiesCapped ? 'from the 200 latest identities' : undefined
        }
        action={
          inConnect ? (
            <Link
              to="/connect"
              search={{ auth: 'federation', issuer: issuer.id }}
              className={SECTION_LINK_CLASS}
            >
              Set up a tool in Connect
            </Link>
          ) : undefined
        }
      >
        {isPermissionDenied(identitiesQuery.error) ? (
          <PermissionState headingLevel={4} />
        ) : identitiesQuery.isError ? (
          <LoadFailure
            what="who signed in"
            error={identitiesQuery.error}
            onRetry={identitiesQuery.refetch}
            retrying={identitiesQuery.isFetching}
          />
        ) : !data.identitiesByIssuer ? (
          <SectionSkeleton label="Loading identities" />
        ) : identities.length === 0 ? (
          <EmptyState
            headingLevel={4}
            title={
              data.identitiesCapped
                ? 'None among the 200 latest identities'
                : 'Nobody has signed in yet'
            }
          />
        ) : (
          <IdentityTable
            key={issuer.id}
            identities={identities}
            nowUnixSecs={data.nowUnixSecs}
            principalNames={data.principalNames}
            extra={
              rules.length > 1
                ? {
                    label: 'Rule',
                    render: ({ rule_id }) =>
                      (rule_id && ruleNames.get(rule_id)) || '',
                  }
                : undefined
            }
            canUnlink={canUnlink}
            onUnlink={(identity) => onRisk({ kind: 'unlink', identity })}
          />
        )}
      </DetailSection>

      <DetailSection collapsible title="Technical details">
        <DetailRows>
          <DetailRow label="Issuer URL">
            <CopyValue value={issuer.issuer_url} label="issuer URL" />
          </DetailRow>
          <DetailRow label="Accepted audiences">
            <span className="flex flex-col items-start gap-1">
              {issuer.audiences.map((audience) => (
                <CopyValue
                  key={audience}
                  value={audience}
                  label={`audience ${audience}`}
                />
              ))}
            </span>
          </DetailRow>
          <DetailRow label="Keys (JWKS)">
            {issuer.inline_jwks ? (
              'Fixed keys saved in cc-lb'
            ) : issuer.jwks_uri ? (
              <CopyValue value={issuer.jwks_uri} label="JWKS address" />
            ) : (
              'Found through OpenID Connect discovery'
            )}
          </DetailRow>
          {issuer.proxy_header ? (
            <DetailRow label="Proxy header">
              <CopyValue value={issuer.proxy_header} label="proxy header" />
            </DetailRow>
          ) : null}
          {issuer.fallback_subject_claim ? (
            <DetailRow label="Fallback subject claim">
              <CopyValue
                value={issuer.fallback_subject_claim}
                label="fallback subject claim"
              />
            </DetailRow>
          ) : null}
          <DetailRow label="ID">
            <CopyValue value={issuer.id} label="identity provider ID" />
          </DetailRow>
          <DetailRow label="Revision">
            {`${exact(issuer.revision)}, changed ${momentLabel(issuer.updated_at_unix_secs)}`}
            {issuer.seeded_by_config ? '. First created from cc-lb.toml.' : ''}
          </DetailRow>
        </DetailRows>
        <div>
          <Button
            iconLeft={<Pencil strokeWidth={1.75} />}
            disabled={!canEditIssuers}
            onClick={edit}
          >
            Edit settings
          </Button>
        </div>
      </DetailSection>
    </DetailPane>
  );
}
