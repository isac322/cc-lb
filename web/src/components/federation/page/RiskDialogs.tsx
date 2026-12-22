import type { ReactNode } from 'react';
import { useState } from 'react';
import { toast } from 'sonner';
import type {
  FederationExternalIdentity,
  FederationIssuer,
  FederationRule,
  FederationSigningKey,
} from '../../../lib/api';
import {
  useDeleteFederationIssuer,
  useDeleteFederationRule,
  useRetireFederationSigningKey,
  useRotateFederationSigningKey,
  useUnlinkFederationIdentity,
  useUpdateFederationIssuer,
  useUpdateFederationRule,
} from '../../../lib/queries';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { undoToast } from '../../kit/undoToast';
import { MAX_TTL_SECS } from './drafts';
import { classifySaveError, errorText } from './errors';
import {
  countOf,
  durationWords,
  matchesEveryone,
  signInAgo,
} from './ruleWords';
import type { FederationData } from './useFederationData';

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
  alternative?: { label: string; description: string; onSelect: () => void };
  confirmLabel: string;
  tone?: 'danger' | 'neutral';
  run: () => Promise<unknown>;
  /** For records with revisions: what to say if it is already gone. */
  goneMessage?: string;
}

/** "3 people or workloads signed in this way, the last 8 min ago." */
function usageSentence(
  identities: readonly FederationExternalIdentity[] | null,
  capped: boolean,
  nowUnixSecs: number,
): string {
  if (!identities) return 'Who signed in this way could not be loaded.';
  if (identities.length === 0) {
    return capped
      ? 'No sign-in through it is among the 200 latest identities.'
      : 'Nobody is linked through it yet.';
  }
  const last = Math.max(...identities.map((item) => item.last_seen_unix_secs));
  const count = identities.length.toLocaleString();
  const noun = identities.length === 1 && !capped ? 'identity' : 'identities';
  return `${capped ? 'At least ' : ''}${count} linked ${noun} signed in through it, the last ${signInAgo(last, nowUnixSecs)}.`;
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
  const updateIssuer = useUpdateFederationIssuer();
  const deleteIssuer = useDeleteFederationIssuer();
  const updateRule = useUpdateFederationRule();
  const deleteRule = useDeleteFederationRule();
  const unlink = useUnlinkFederationIdentity();
  const rotate = useRotateFederationSigningKey();
  const retire = useRetireFederationSigningKey();
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  const issuers = data.issuersQuery.data?.issuers ?? [];
  const rules = data.rulesQuery.data?.rules ?? [];
  const tokensNote = (secs: number) =>
    `Tokens already handed out keep working until they expire, within ${durationWords(secs)}.`;

  const switchIssuer = async (issuer: FederationIssuer, enabled: boolean) => {
    const saved = await updateIssuer.mutateAsync({
      id: issuer.id,
      revision: issuer.revision,
      body: { enabled },
    });
    undoToast({
      message: `${enabled ? 'Turned on' : 'Turned off'} ${issuer.name}`,
      onUndo: () => {
        updateIssuer
          .mutateAsync({
            id: issuer.id,
            revision: saved.revision,
            body: { enabled: !enabled },
          })
          .catch((cause: unknown) =>
            toast.error(errorText(cause, `Could not undo ${issuer.name}.`)),
          );
      },
    });
  };
  const switchRule = async (rule: FederationRule, enabled: boolean) => {
    const saved = await updateRule.mutateAsync({
      id: rule.id,
      revision: rule.revision,
      body: { enabled },
    });
    undoToast({
      message: `${enabled ? 'Turned on' : 'Turned off'} rule ${rule.name}`,
      onUndo: () => {
        updateRule
          .mutateAsync({
            id: rule.id,
            revision: saved.revision,
            body: { enabled: !enabled },
          })
          .catch((cause: unknown) =>
            toast.error(errorText(cause, `Could not undo ${rule.name}.`)),
          );
      },
    });
  };

  const impactOf = (request: RiskyAction): Impact | null => {
    switch (request.kind) {
      case 'switch-issuer':
      case 'delete-issuer': {
        const issuer = issuers.find(({ id }) => id === request.id);
        if (!issuer) return null;
        const own = data.rulesByIssuer?.get(issuer.id) ?? [];
        const active = own.filter((rule) => rule.enabled);
        const linked = data.identitiesByIssuer
          ? (data.identitiesByIssuer.get(issuer.id) ?? [])
          : null;
        const used = usageSentence(
          linked,
          data.identitiesCapped,
          data.nowUnixSecs,
        );
        const longest = Math.max(0, ...own.map((rule) => rule.token_ttl_secs));
        const tokens = tokensNote(longest || MAX_TTL_SECS);
        if (request.kind === 'delete-issuer') {
          return {
            title: `Delete ${issuer.name}?`,
            stops: [
              issuer.enabled
                ? `Nobody can sign in through it any more. ${used}`
                : used,
              tokens,
              ...(linked && linked.length > 0
                ? [
                    'Linked identities stay on their principals and move to “Unmatched identities”.',
                  ]
                : []),
            ],
            lost: ['Its address, audiences and other settings.'],
            alternative: issuer.enabled
              ? {
                  label: 'Turn off instead',
                  description:
                    'Turning it off stops sign-in and keeps the settings.',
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
              toast.success(`Deleted ${issuer.name}`);
              onIssuerDeleted();
            },
          };
        }
        return issuer.enabled
          ? {
              title: `Turn off ${issuer.name}?`,
              stops: [
                `New sign-ins through it are refused. ${used}`,
                ...(issuer.proxy_header
                  ? [
                      `Requests signed in by the ${issuer.proxy_header} header are refused at once.`,
                    ]
                  : []),
                tokens,
                'Its rules and linked identities stay as they are.',
              ],
              confirmLabel: `Turn off ${issuer.name}`,
              run: () => switchIssuer(issuer, false),
            }
          : {
              title: `Turn on ${issuer.name}?`,
              stops: [
                active.length > 0
                  ? `Everyone who matches its ${countOf(active.length, 'active rule')} can sign in: ${active.map((rule) => rule.name).join(', ')}.`
                  : data.rulesByIssuer
                    ? 'It has no active rule, so nobody can sign in until you turn one on.'
                    : 'Everyone who matches one of its active rules can sign in.',
              ],
              tone: 'neutral',
              confirmLabel: `Turn on ${issuer.name}`,
              run: () => switchIssuer(issuer, true),
            };
      }
      case 'switch-rule':
      case 'delete-rule': {
        const rule = rules.find(({ id }) => id === request.id);
        if (!rule) return null;
        const issuer = issuers.find(({ id }) => id === rule.issuer_id);
        const linked =
          data.identitiesQuery.data?.identities.filter(
            ({ rule_id }) => rule_id === rule.id,
          ) ?? null;
        const used = usageSentence(
          linked,
          data.identitiesCapped,
          data.nowUnixSecs,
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
            lost: ['Its conditions and defaults.'],
            alternative: rule.enabled
              ? {
                  label: 'Turn off instead',
                  description:
                    'Turning it off stops sign-in and keeps the rule.',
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
              toast.success(`Deleted rule ${rule.name}`);
            },
          };
        }
        return rule.enabled
          ? {
              title: `Turn off rule ${rule.name}?`,
              stops: [...stops, 'The rule stays and can be turned on again.'],
              confirmLabel: `Turn off ${rule.name}`,
              run: () => switchRule(rule, false),
            }
          : {
              title: `Turn on rule ${rule.name}?`,
              stops: [
                matchesEveryone(rule.match_claims)
                  ? `It has no condition, so everyone ${issuer?.name ?? 'the identity provider'} signs in is let in.`
                  : 'Everyone who matches it can sign in again.',
                ...(issuer && !issuer.enabled
                  ? [
                      `${issuer.name} is off, so this changes nothing until you turn it on.`,
                    ]
                  : []),
              ],
              tone: 'neutral',
              confirmLabel: `Turn on ${rule.name}`,
              run: () => switchRule(rule, true),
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
            `cc-lb forgets that this identity is ${name}. It last signed in ${signInAgo(identity.last_seen_unix_secs, data.nowUnixSecs)}.`,
            `If it signs in again and a rule matches, it may get a new principal instead of ${name}.`,
            `The principal ${name} stays, with its keys and usage.`,
            tokensNote(MAX_TTL_SECS),
          ],
          confirmLabel: `Unlink ${who}`,
          run: async () => {
            await unlink.mutateAsync(identity.id);
            toast.success(`Unlinked ${who}`);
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
            ? [
                'A new key signs every token from now on.',
                'The current key stops signing, but tokens it already signed keep working until they expire, within 1 hour.',
                'You can retire the old key after that.',
              ]
            : [
                'cc-lb signs the tokens it hands out with this key. It would create one at the first sign-in anyway.',
              ],
          tone: 'neutral',
          confirmLabel: active ? 'Rotate signing key' : 'Create signing key',
          run: async () => {
            const { signing_key } = await rotate.mutateAsync();
            toast.success(`New signing key ${signing_key.kid}`);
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
              : 'Tokens it signed stop working at once. Clients that hold one need a new token.',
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
            toast.success(`Retired signing key ${key.kid}`);
          },
        };
      }
    }
  };

  const impact = action ? impactOf(action) : null;
  const close = () => {
    setError(null);
    onClose();
  };
  const confirm = async (current: Impact) => {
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
      if (!stale || !action || !('id' in action)) {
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
        return;
      }
      setError(
        'It changed elsewhere while this was open. The latest version is loaded. Check it, then confirm again.',
      );
    } finally {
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
      onCancel={close}
      onConfirm={() => void confirm(impact)}
    />
  );
}
