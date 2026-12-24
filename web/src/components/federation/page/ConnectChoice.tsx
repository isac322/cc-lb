import { toast } from 'sonner';
import type {
  FederationConnect,
  FederationConnectBody,
  FederationIssuer,
} from '../../../lib/api';
import { reportFailure } from '../../../lib/errors';
import {
  useFederationConnect,
  useUpdateFederationConnect,
} from '../../../lib/queries';
import { undoToast } from '../../kit/undoToast';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Button, Notice } from '../../ui/primitives';
import { Select, type SelectOption } from '../../ui/Select';
import { classifySaveError, errorText } from './errors';

type Choice = 'default' | 'offered' | 'hidden';

const OPTIONS: readonly (SelectOption & { value: Choice })[] = [
  { value: 'default', label: 'Default' },
  { value: 'offered', label: 'Offered' },
  { value: 'hidden', label: 'Hidden' },
];

const SAVED: Record<Choice, (name: string) => string> = {
  default: (name) => `Connect now starts with ${name}`,
  offered: (name) => `Connect now offers ${name}`,
  hidden: (name) => `Connect no longer offers ${name}`,
};

function choiceOf(body: FederationConnectBody, id: string): Choice {
  if (body.default_issuer_id === id) return 'default';
  return body.hidden_issuer_ids.includes(id) ? 'hidden' : 'offered';
}

function withChoice(
  { default_issuer_id, hidden_issuer_ids }: FederationConnectBody,
  id: string,
  choice: Choice,
): FederationConnectBody {
  const others = hidden_issuer_ids.filter((hidden) => hidden !== id);
  return {
    default_issuer_id:
      choice === 'default'
        ? id
        : default_issuer_id === id
          ? null
          : default_issuer_id,
    hidden_issuer_ids: choice === 'hidden' ? [...others, id] : others,
  };
}

/** Whether the Connect page offers this provider. Saved as soon as it is picked. */
export function ConnectChoice({
  issuer,
  canEdit,
}: {
  issuer: FederationIssuer;
  canEdit: boolean;
}) {
  const query = useFederationConnect();
  const update = useUpdateFederationConnect();
  const current = query.data;
  const shown = (update.isPending && update.variables.body) || current;

  const save = async (before: FederationConnect, choice: Choice) => {
    let saved: FederationConnect;
    try {
      saved = await update.mutateAsync({
        revision: before.revision,
        body: withChoice(before, issuer.id, choice),
      });
    } catch (cause) {
      reportFailure('In Connect was not changed', cause);
      void query.refetch();
      return;
    }
    undoToast({
      message: SAVED[choice](issuer.name),
      onUndo: () => {
        // On the revision this save made: the server refuses it if anybody
        // changed the setting since.
        update
          .mutateAsync({
            revision: saved.revision,
            body: {
              default_issuer_id: before.default_issuer_id,
              hidden_issuer_ids: before.hidden_issuer_ids,
            },
          })
          .catch((cause: unknown) => {
            if (classifySaveError(cause, '').stale) {
              toast.error('Not undone: it was changed again since.');
            } else {
              reportFailure('In Connect was not changed back', cause);
            }
            void query.refetch();
          });
      },
    });
  };

  return (
    <DetailSection
      title="In Connect"
      titleAddon={
        <HelpIcon
          label="About In Connect"
          text="Default: Connect starts with it. Hidden: Connect does not list it. Who can sign in stays the same."
        />
      }
      action={
        query.isError && !current ? undefined : (
          <Select
            aria-label={`${issuer.name} in Connect`}
            disabled={!canEdit || !current || update.isPending}
            placeholder="Loading"
            value={shown ? choiceOf(shown, issuer.id) : ''}
            options={OPTIONS}
            onChange={(value) => {
              const next = OPTIONS.find((option) => option.value === value);
              if (!current || !next) return;
              if (next.value === choiceOf(current, issuer.id)) return;
              void save(current, next.value);
            }}
          />
        )
      }
    >
      {query.isError && !current ? (
        <Notice
          tone="danger"
          title="Could not load what Connect offers"
          action={<Button onClick={() => void query.refetch()}>Retry</Button>}
        >
          {errorText(query.error, 'The server did not answer.')}
        </Notice>
      ) : null}
    </DetailSection>
  );
}
