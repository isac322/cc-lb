import type { ReactNode } from 'react';
import { useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  type FederationExternalIdentity,
  type FederationSigningKey,
} from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import {
  useDeleteFederationIssuer,
  useDeleteFederationRule,
  useRetireFederationSigningKey,
  useRotateFederationSigningKey,
  useUnlinkFederationIdentity,
} from '../../../lib/queries';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { PAGE_TITLE_ID } from '../../layout/pageTitle';
import { MAX_TTL_SECS } from './drafts';
import { classifySaveError } from './errors';
import { durationWords, signInAgo, usageSentence } from './ruleWords';
import type { FederationData } from './useFederationData';
import { useSwitches } from './useSwitches';

/** Takes focus when a rule is deleted. */
export const ADD_RULE_ID = 'federation-add-rule';

export type RiskyAction =
  | { kind: 'switch-issuer'; id: string }
  | { kind: 'delete-issuer'; id: string }
  | { kind: 'switch-rule'; id: string }
  | { kind: 'delete-rule'; id: string }
  | { kind: 'unlink'; identity: FederationExternalIdentity }
  | { kind: 'rotate' }
  | { kind: 'retire'; key: FederationSigningKey };

interface Impact {
  title: string;
  stops: ReactNode[];
  lost?: ReactNode[];
  alternative?: { label: string; description?: string; onSelect: () => void };
  confirmLabel: string;
  tone?: 'danger' | 'neutral';
  run: () => Promise<unknown>;
  /** For records with revisions: what to say if it is already gone. */
  goneMessage?: string;
}

export function RiskDialogs({
  action,
  open,
  onClose,
  onSwitchTo,
  onIssuerDeleted,
  data,
}: {
  /** Kept after closing, so the dialog does not go blank while it fades. */
  action: RiskyAction | null;
  open: boolean;
  onClose: () => void;
  /** Replaces the open question with its reversible alternative. */
  onSwitchTo: (action: RiskyAction) => void;
  onIssuerDeleted: () => void;
  data: FederationData;
}) {
  const { context } = useNumbers();
  const { switchIssuer, switchRule } = useSwitches(data);
  const deleteIssuer = useDeleteFederationIssuer();
  const deleteRule = useDeleteFederationRule();
  const unlink = useUnlinkFederationIdentity();
  const rotate = useRotateFederationSigningKey();
  const retire = useRetireFederationSigningKey();
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  const issuers = data.issuersQuery.data?.issuers ?? [];
  const rules = data.rulesQuery.data?.rules ?? [];
  const tokensNote = (secs: number) =>
    `Tokens already handed out keep working until they expire, within ${durationWords(secs, context)}.`;

  const impactOf = (request: RiskyAction): Impact | null => {
    switch (request.kind) {
      case 'switch-issuer':
      case 'delete-issuer': {
        const issuer = issuers.find(({ id }) => id === request.id);
        if (!issuer) return null;
        const own = data.rulesByIssuer?.get(issuer.id) ?? [];
        const linked = data.identitiesByIssuer
          ? (data.identitiesByIssuer.get(issuer.id) ?? [])
          : null;
        const used = usageSentence(
          linked,
          data.identitiesCapped,
          data.nowUnixSecs,
          context,
        );
        const longest = Math.max(0, ...own.map((rule) => rule.token_ttl_secs));
        const tokens = tokensNote(longest || MAX_TTL_SECS);
        if (request.kind === 'delete-issuer') {
          return {
            title: `Delete ${issuer.name}?`,
            stops: [
              used,
              tokens,
              ...(linked && linked.length > 0
                ? ['Linked identities move to “Unmatched identities”.']
                : []),
            ],
            lost: ['Its settings. To get them back, add it again.'],
            alternative: issuer.enabled
              ? {
                  label: 'Turn off instead',
                  description: 'Keeps the settings.',
                  onSelect: () =>
                    onSwitchTo({ kind: 'switch-issuer', id: issuer.id }),
                }
              : undefined,
            confirmLabel: `Delete ${issuer.name}`,
            goneMessage: `${issuer.name} was already deleted`,
            run: async () => {
              await deleteIssuer.mutateAsync({
                id: issuer.id,
                revision: issuer.revision,
              });
              toast.success(`${issuer.name} deleted`);
              onIssuerDeleted();
            },
          };
        }
        return {
          title: `Turn off ${issuer.name}?`,
          stops: [
            used,
            ...(issuer.proxy_header
              ? [
                  `Requests signed in by the ${issuer.proxy_header} header are refused at once.`,
                ]
              : []),
            tokens,
          ],
          confirmLabel: `Turn off ${issuer.name}`,
          run: () => switchIssuer(issuer, false),
        };
      }
      case 'switch-rule':
      case 'delete-rule': {
        const rule = rules.find(({ id }) => id === request.id);
        if (!rule) return null;
        const linked =
          data.identitiesQuery.data?.identities.filter(
            ({ rule_id }) => rule_id === rule.id,
          ) ?? null;
        const used = usageSentence(
          linked,
          data.identitiesCapped,
          data.nowUnixSecs,
          context,
        );
        const stops = [
          `People and workloads that match only this rule can no longer sign in. ${used}`,
          tokensNote(rule.token_ttl_secs),
        ];
        if (request.kind === 'delete-rule') {
          return {
            title: `Delete rule ${rule.name}?`,
            stops: [
              ...(rule.enabled ? stops : [used]),
              ...(rule.mapping_mode === 'jit_human'
                ? ['Principals it created stay, with their keys and usage.']
                : []),
            ],
            lost: ['The rule. To get it back, add it again.'],
            alternative: rule.enabled
              ? {
                  label: 'Turn off instead',
                  onSelect: () =>
                    onSwitchTo({ kind: 'switch-rule', id: rule.id }),
                }
              : undefined,
            confirmLabel: `Delete rule ${rule.name}`,
            goneMessage: `Rule ${rule.name} was already deleted`,
            run: async () => {
              await deleteRule.mutateAsync({
                id: rule.id,
                revision: rule.revision,
              });
              toast.success(`Rule ${rule.name} deleted`);
            },
          };
        }
        return {
          title: `Turn off rule ${rule.name}?`,
          stops,
          confirmLabel: `Turn off ${rule.name}`,
          run: () => switchRule(rule, false),
        };
      }
      case 'unlink': {
        const { identity } = request;
        const name =
          data.principalNames.get(identity.principal_id) ??
          identity.principal_id;
        const who = identity.email_snapshot ?? identity.subject;
        return {
          title: `Unlink ${who}?`,
          stops: [
            `Last sign-in ${signInAgo(identity.last_seen_unix_secs, data.nowUnixSecs, context)}.`,
            `If it signs in again and a rule matches, it may get a new principal instead of ${name}.`,
            tokensNote(MAX_TTL_SECS),
          ],
          confirmLabel: `Unlink ${who}`,
          run: async () => {
            await unlink.mutateAsync(identity.id);
            toast.success(`${who} unlinked`);
          },
        };
      }
      case 'rotate': {
        const active = data.keysQuery.data?.signing_keys.some(
          ({ status }) => status === 'active',
        );
        return {
          title: active ? 'Rotate the signing key?' : 'Create a signing key?',
          stops: active
            ? ['Tokens already signed work until they expire, within 1 hour.']
            : [],
          tone: 'neutral',
          confirmLabel: active ? 'Rotate signing key' : 'Create signing key',
          run: async () => {
            const { signing_key } = await rotate.mutateAsync();
            toast.success(`Signing key ${signing_key.kid} added`);
          },
        };
      }
      case 'retire': {
        const { key } = request;
        const since = key.rotated_at_unix_secs;
        const drained =
          since != null && Date.now() / 1000 - since > MAX_TTL_SECS;
        return {
          title: 'Retire this signing key?',
          stops: [
            drained
              ? 'Every token it signed has already expired, so no client notices.'
              : 'Tokens it signed stop working at once.',
            <>
              Key{' '}
              <span className="font-mono text-data [overflow-wrap:anywhere]">
                {key.kid}
              </span>
            </>,
          ],
          lost: ['A retired key cannot be used again.'],
          confirmLabel: 'Retire key',
          run: async () => {
            await retire.mutateAsync(key.kid);
            toast.success(`Signing key ${key.kid} retired`);
          },
        };
      }
    }
  };

  // A deleted record leaves the lists before its question closes. The question
  // stays until then, so it can hand focus to what is left.
  const lastImpact = useRef<Impact | null>(null);
  lastImpact.current = action ? (impactOf(action) ?? lastImpact.current) : null;
  const impact = lastImpact.current;
  const close = () => {
    setError(null);
    onClose();
  };
  // The pending state arrives a render late; a double click is faster.
  const running = useRef(false);
  const confirm = async (current: Impact) => {
    if (running.current) return;
    running.current = true;
    setPending(true);
    setError(null);
    try {
      await current.run();
      close();
    } catch (cause) {
      const { message, stale } = classifySaveError(
        cause,
        'The change was not saved.',
      );
      const missing = cause instanceof ApiError && cause.status === 404;
      if (!(stale || missing) || !action || !('id' in action)) {
        setError(message);
        return;
      }
      const [issuersNow, rulesNow] = await Promise.all([
        data.issuersQuery.refetch(),
        data.rulesQuery.refetch(),
      ]);
      const now = action.kind.endsWith('issuer')
        ? issuersNow.data?.issuers
        : rulesNow.data?.rules;
      if (now && !now.some(({ id }) => id === action.id)) {
        toast.info(current.goneMessage ?? 'It was deleted elsewhere');
        close();
        if (action.kind.endsWith('issuer')) onIssuerDeleted();
        return;
      }
      setError(
        'It changed elsewhere while this was open. The latest version is loaded. Check it, then confirm again.',
      );
    } finally {
      running.current = false;
      setPending(false);
    }
  };

  if (!impact) return null;
  return (
    <ImpactDialog
      open={open}
      title={impact.title}
      stops={impact.stops}
      lost={impact.lost}
      alternative={impact.alternative}
      confirmLabel={impact.confirmLabel}
      tone={impact.tone}
      pending={pending}
      error={error}
      // The menu that opened it is deleted with its rule or identity.
      finalFocus={() => {
        const title = () =>
          document.querySelector<HTMLElement>('[data-detail-title]') ??
          document.getElementById(PAGE_TITLE_ID);
        if (action?.kind === 'delete-issuer') {
          // The next provider, or the list on a phone, took its place.
          return issuers.some(({ id }) => id === action.id) ? true : title();
        }
        if (action?.kind === 'delete-rule') {
          return rules.some(({ id }) => id === action.id)
            ? true
            : document.getElementById(ADD_RULE_ID);
        }
        if (action?.kind === 'unlink') {
          const { id } = action.identity;
          return data.identitiesQuery.data?.identities.some(
            (identity) => identity.id === id,
          )
            ? true
            : title();
        }
        return true;
      }}
      onCancel={close}
      onConfirm={() => void confirm(impact)}
    />
  );
}
