import { Link } from '@tanstack/react-router';
import { Copy, History, Link2, Pencil, Plus, Trash2 } from 'lucide-react';
import { type FederationIssuer, isPermissionDenied } from '../../../lib/api';
import { shortIssuerHost } from '../../../lib/federationRuleSummary';
import { auditLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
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
import { PermissionState } from '../../ui/PermissionState';
import {
  Button,
  EmptyState,
  Notice,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../../ui/primitives';
import { errorText } from './errors';
import type { EditorRequest } from './FederationPage';
import { IdentityTable } from './IdentityTable';
import { Breakable, CopyValue } from './parts';
import type { RiskyAction } from './RiskDialogs';
import { RuleList } from './RuleList';
import { countOf, signInAgo } from './ruleWords';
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
  const identities = data.identitiesByIssuer?.get(issuer.id);
  const active = rules.filter((rule) => rule.enabled).length;
  const parts: StatusPart[] = [];
  if (!issuer.enabled) {
    parts.push({ text: 'Turned off. New sign-ins are refused.' });
  } else if (data.rulesByIssuer && active === 0) {
    parts.push({
      text:
        rules.length === 0
          ? 'Nobody can sign in yet, because it has no rule.'
          : 'Nobody can sign in, because all its rules are off.',
      tone: 'warn',
    });
  }
  // "Nobody can sign in" already answers it while nobody has.
  if (data.identitiesByIssuer && (identities || parts.length === 0)) {
    const count = identities?.length ?? 0;
    const last = Math.max(
      0,
      ...(identities ?? []).map((item) => item.last_seen_unix_secs),
    );
    parts.push({
      text:
        count === 0
          ? data.identitiesCapped
            ? 'No sign-in among the 200 latest identities.'
            : 'Nobody has signed in yet.'
          : `${data.identitiesCapped ? 'At least ' : ''}${countOf(count, 'identity', 'identities')} signed in, the last ${signInAgo(last, data.nowUnixSecs)}.`,
    });
  }
  if (!canEdit)
    parts.push({ text: 'Your role can view it but not change it.' });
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
  const { momentLabel } = useNumbers();
  const { rulesQuery, identitiesQuery } = data;
  const rules = data.rulesByIssuer?.get(issuer.id) ?? [];
  const identities = data.identitiesByIssuer?.get(issuer.id) ?? [];
  const ruleNames = new Map(rules.map((rule) => [rule.id, rule.name]));
  const host = shortIssuerHost(issuer.issuer_url);
  const editReason = canEditIssuers
    ? undefined
    : 'Your role cannot change identity providers';
  const edit = () => onEdit({ kind: 'issuer', issuerId: issuer.id });
  const addRule = () =>
    onEdit({ kind: 'rule', issuerId: issuer.id, ruleId: null });
  const addRuleButton = (
    <Button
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
          kind={
            <span className="[overflow-wrap:anywhere]">
              <Breakable text={host} />
            </span>
          }
          id={issuer.id}
          idLabel="Identity provider ID"
          enabled={issuer.enabled}
          enabledDisabled={!canEditIssuers}
          switchLabel={`Sign-in through ${issuer.name}`}
          onEnabledChange={() =>
            onRisk({ kind: 'switch-issuer', id: issuer.id })
          }
          statusSentence={
            <StatusSentence parts={statusOf(issuer, data, canEditIssuers)} />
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
                  onSelect: () => void copy(issuer.issuer_url, 'Issuer URL'),
                },
                {
                  id: 'copy-id',
                  label: 'Copy ID',
                  icon: <Copy />,
                  onSelect: () => void copy(issuer.id, 'Identity provider ID'),
                },
                {
                  id: 'audit',
                  label: 'View in Audit',
                  icon: <History />,
                  to: auditLink({ kind: 'issuer', id: issuer.id }),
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
                      ? `Delete its ${countOf(rules.length, 'rule')} first`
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
        description={
          canEditRules
            ? 'who may sign in, and as whom'
            : 'your role can view them but not change them'
        }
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
          <Notice
            tone="danger"
            title="Could not load the rules"
            action={
              <Button onClick={() => void rulesQuery.refetch()}>Retry</Button>
            }
          >
            {errorText(rulesQuery.error, 'The server did not answer.')}
          </Notice>
        ) : null}
        {rulesQuery.isError ? null : !data.rulesByIssuer ? (
          <SectionSkeleton label="Loading rules" />
        ) : rules.length === 0 ? (
          <EmptyState
            headingLevel={4}
            title="No rules yet"
            description={`A rule says who may sign in through ${issuer.name} and which principal they get. Without one, every sign-in is refused.`}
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

      <DetailSection
        title="People and workloads that signed in"
        description={
          data.identitiesCapped ? 'from the 200 latest identities' : undefined
        }
        action={
          <Link
            to="/connect"
            search={{ auth: 'federation' } as never}
            className={SECTION_LINK_CLASS}
          >
            Set up a client in Connect
          </Link>
        }
      >
        {isPermissionDenied(identitiesQuery.error) ? (
          <PermissionState headingLevel={4} />
        ) : identitiesQuery.isError ? (
          <Notice
            tone="danger"
            title="Could not load who signed in"
            action={
              <Button onClick={() => void identitiesQuery.refetch()}>
                Retry
              </Button>
            }
          >
            {errorText(identitiesQuery.error, 'The server did not answer.')}
          </Notice>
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
            description={
              data.identitiesCapped
                ? 'Older sign-ins through this identity provider are not shown.'
                : 'Each person appears here after the first sign-in, linked to their principal.'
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

      <DetailSection
        collapsible
        title="Technical details"
        description={`${countOf(issuer.audiences.length, 'audience')}, ${
          issuer.inline_jwks
            ? 'fixed keys'
            : issuer.jwks_uri
              ? 'keys from a set address'
              : 'keys found automatically'
        }${issuer.proxy_header ? ', proxy header' : ''}`}
      >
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
          <DetailRow label="How clients sign in">
            <span className="flex flex-col gap-1">
              <span>
                A token exchange at{' '}
                <span className="font-mono text-data">
                  POST /v1/oauth/token
                </span>{' '}
                (RFC 7523)
              </span>
              {issuer.proxy_header ? (
                <span>
                  or the proxy header{' '}
                  <CopyValue value={issuer.proxy_header} label="proxy header" />
                </span>
              ) : null}
            </span>
          </DetailRow>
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
            {`${issuer.revision}, changed ${momentLabel(issuer.updated_at_unix_secs)}`}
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
