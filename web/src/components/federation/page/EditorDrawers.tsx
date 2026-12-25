import { type ReactNode, useId, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { toast } from 'sonner';
import type { FederationIssuer, FederationRule } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import {
  useCreateFederationRule,
  useUpdateFederationIssuer,
  useUpdateFederationRule,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
import { filledCaps } from '../../principals/LimitsEditor';
import { useZeroCapConfirm } from '../../principals/ZeroCapConfirm';
import { Button, Drawer } from '../../ui/primitives';
import {
  claimsKey,
  claimsOf,
  createRuleBody,
  hasRuleErrors,
  ISSUER_FIELD_LABELS,
  issuerBody,
  issuerDraft,
  issuerErrors,
  RULE_FIELD_LABELS,
  type RuleDraft,
  ruleDraft,
  ruleErrors,
  templateOf,
  ttlSecs,
  updateRuleBody,
} from './drafts';
import { TAKEN_TEXT, type TakenField, takenField } from './errors';
import { IssuerFields } from './IssuerFields';
import { focusFirstError, useShownErrors } from './parts';
import { newRuleFor } from './presets';
import { RuleFields } from './RuleFields';
import { RuleSentence, ruleNotes, usageSentence } from './ruleWords';
import type { FederationData } from './useFederationData';
import { useRecordDraft } from './useRecordDraft';

const GUARDED_SEARCH = ['selectedId', 'tab'] as const;
/** Whom the caps of a rule apply to. */
export const NEW_PRINCIPALS = 'principals this rule creates';

/** Drawer, unsaved-work guard, preview and the two buttons. */
function EditorFrame({
  open,
  onClose,
  title,
  description,
  dirty,
  subject,
  pending,
  blocked,
  saveLabel,
  onSave,
  preview,
  notice,
  editing,
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  description?: ReactNode;
  dirty: boolean;
  subject: string;
  pending: boolean;
  blocked: boolean;
  saveLabel: string;
  /** Resolves to true once saved. */
  onSave: (form: HTMLElement | null) => Promise<boolean>;
  preview?: ReactNode;
  /** A problem with saving; it stands beside the buttons, always in view. */
  notice: ReactNode;
  /** Off while something new is added: that form starts at its first field. */
  editing: boolean;
  children: ReactNode;
}) {
  const formId = useId();
  const formRef = useRef<HTMLFormElement>(null);
  const guard = useDirtyGuard({
    dirty: open && dirty,
    searchKeys: GUARDED_SEARCH,
  });
  // The pending state arrives a render late; a double click is faster.
  const saving = useRef(false);
  const idle = editing && !dirty;
  const save = async () => {
    if (pending || blocked || idle || saving.current) return;
    saving.current = true;
    try {
      if (await onSave(formRef.current)) {
        guard.release();
        onClose();
      }
    } finally {
      saving.current = false;
    }
  };
  const requestClose = () => {
    if (!pending) guard.guardClose(onClose);
  };
  useOverlayHistory(open, requestClose);
  return (
    <>
      <Drawer
        open={open}
        width="lg"
        opening={editing ? 'title' : 'field'}
        title={title}
        description={description}
        onOpenChange={(next, details) => {
          if (next) return;
          if (pending || dirty) details.cancel();
          requestClose();
        }}
        footer={
          <>
            {notice ? (
              <div className="mb-1 max-h-[40dvh] w-full overflow-y-auto">
                {notice}
              </div>
            ) : preview ? (
              <div
                className="mb-1 max-h-28 w-full overflow-y-auto"
                aria-live="polite"
              >
                {preview}
              </div>
            ) : null}
            <Button disabled={pending} onClick={onClose}>
              Cancel
            </Button>
            <Button
              type="submit"
              form={formId}
              variant="primary"
              loading={pending}
              disabled={blocked || idle}
            >
              {saveLabel}
            </Button>
          </>
        }
      >
        <form
          id={formId}
          ref={formRef}
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
          className="flex flex-col gap-6 px-4 py-5"
        >
          {children}
        </form>
      </Drawer>
      <DirtyGuardDialog guard={guard} subject={subject} />
    </>
  );
}

/** A value the server refused as taken stays marked until it is changed. */
export function useTaken<D extends { name: string }>(draft: D) {
  const [taken, setTaken] = useState<{
    field: TakenField & keyof D;
    value: unknown;
  } | null>(null);
  return {
    errors:
      taken && draft[taken.field] === taken.value
        ? { [taken.field]: TAKEN_TEXT[taken.field] }
        : {},
    /** Whether the failure is about one field, which then says so. */
    note: (error: unknown): boolean => {
      const field = takenField(error);
      if (!field || !(field in draft)) return false;
      const key = field as TakenField & keyof D;
      // This runs after a request, so React would draw the mark only later.
      flushSync(() => setTaken({ field: key, value: draft[key] }));
      return true;
    },
  };
}

export function IssuerDrawer({
  open,
  onClose,
  issuer,
  data,
}: {
  open: boolean;
  onClose: () => void;
  issuer: FederationIssuer;
  data: FederationData;
}) {
  const update = useUpdateFederationIssuer();
  const shown = useShownErrors();
  const form = useRecordDraft({
    record: issuer,
    initial: issuerDraft(issuer),
    toDraft: issuerDraft,
    labels: ISSUER_FIELD_LABELS,
    noun: 'identity provider',
    loadLatest: async () => {
      const { data: fresh, isError } = await data.issuersQuery.refetch();
      if (isError || !fresh) throw new Error('refetch failed');
      return fresh.issuers.find(({ id }) => id === issuer.id) ?? null;
    },
  });
  const { draft, record } = form;
  const taken = useTaken(draft);
  const errors = { ...issuerErrors(draft), ...taken.errors };
  const { context } = useNumbers();
  // Sign-ins are matched by this address, so another one starts over.
  const [question, setQuestion] = useState<((yes: boolean) => void) | null>(
    null,
  );
  const answer = (yes: boolean) => {
    setQuestion(null);
    question?.(yes);
  };
  const saved = (record ?? issuer).issuer_url;
  const linked = data.identitiesByIssuer
    ? (data.identitiesByIssuer.get(issuer.id) ?? [])
    : null;
  const mayCutOff = async () => {
    if (
      draft.issuerUrl.trim() === saved ||
      (linked?.length === 0 && !data.identitiesCapped)
    ) {
      return true;
    }
    const { promise, resolve } = Promise.withResolvers<boolean>();
    setQuestion(() => resolve);
    return promise;
  };
  return (
    <EditorFrame
      open={open}
      onClose={onClose}
      title={`Edit ${issuer.name}`}
      dirty={form.dirty}
      subject={issuer.name}
      pending={update.isPending}
      blocked={form.blocked}
      saveLabel="Save changes"
      editing
      notice={form.notice}
      onSave={async (root) => {
        shown.showAll();
        if (Object.values(errors).some(Boolean)) {
          focusFirstError(root);
          return false;
        }
        if (!(await mayCutOff())) return false;
        form.clearProblem();
        try {
          await update.mutateAsync({
            id: issuer.id,
            revision: (record ?? issuer).revision,
            body: issuerBody(draft),
          });
          toast.success(`${draft.name.trim()} saved`);
          return true;
        } catch (error) {
          if (taken.note(error)) focusFirstError(root);
          else await form.fail(error);
          return false;
        }
      }}
    >
      <IssuerFields
        draft={draft}
        onChange={form.change}
        errors={errors}
        shown={shown}
        disabled={update.isPending}
      />
      <ImpactDialog
        open={question !== null}
        title={`Change the issuer URL of ${issuer.name}?`}
        stops={[
          usageSentence(
            linked,
            data.identitiesCapped,
            data.nowUnixSecs,
            context,
          ),
          'Linked identities move to “Unmatched identities”. If they sign in again and a rule matches, they may get new principals.',
        ]}
        confirmLabel="Change issuer URL"
        onCancel={() => answer(false)}
        onConfirm={() => answer(true)}
      />
    </EditorFrame>
  );
}

/** The live sentence for a draft; blanks show as an ellipsis. */
export function RulePreview({
  draft,
  data,
}: {
  draft: RuleDraft;
  data: FederationData;
}) {
  const claims = claimsOf(draft, '…');
  const template = templateOf(draft);
  const { limits, warnings } = ruleNotes(
    claims,
    draft.mode === 'jit_human' ? template : null,
    useNumbers(),
  );
  return (
    <>
      <RuleSentence
        claims={claims}
        mode={draft.mode}
        targetId={draft.targetPrincipalId}
        targetName={data.principalNames.get(draft.targetPrincipalId)}
        targetMissing={data.principalsQuery.data !== undefined}
        template={template}
        ttlSecs={ttlSecs(draft)}
      />
      {limits || warnings ? (
        <p className="mt-1 text-body-sm text-text-faint">
          <span className="inline-block first-letter:uppercase">{limits}</span>
          {warnings ? (
            <span className="font-medium text-warn-text">
              {`${limits ? '. ' : ''}${warnings}`}
            </span>
          ) : null}
        </p>
      ) : null}
    </>
  );
}

export function RuleDrawer({
  open,
  onClose,
  issuer,
  rule,
  data,
}: {
  open: boolean;
  onClose: () => void;
  issuer: FederationIssuer;
  /** Null to add one. */
  rule: FederationRule | null;
  data: FederationData;
}) {
  const create = useCreateFederationRule();
  const update = useUpdateFederationRule();
  const pending = create.isPending || update.isPending;
  const zeroCaps = useZeroCapConfirm();
  const shown = useShownErrors();
  const initial = useRef<RuleDraft | null>(null);
  initial.current ??= rule ? ruleDraft(rule) : newRuleFor(issuer);
  const form = useRecordDraft<FederationRule, RuleDraft>({
    record: rule,
    initial: initial.current,
    toDraft: ruleDraft,
    labels: RULE_FIELD_LABELS,
    noun: 'rule',
    loadLatest: async () => {
      const { data: fresh, isError } = await data.rulesQuery.refetch();
      if (isError || !fresh) throw new Error('refetch failed');
      return fresh.rules.find(({ id }) => id === rule?.id) ?? null;
    },
  });
  const { draft } = form;
  const taken = useTaken(draft);
  const errors = {
    ...ruleErrors(draft, {
      audiences: issuer.audiences,
      nameRequired: rule !== null,
      github: issuer.issuer_url.includes('token.actions.githubusercontent.com'),
    }),
    ...taken.errors,
  };
  const key = claimsKey(claimsOf(draft));
  const twin = data.rulesByIssuer
    ?.get(issuer.id)
    ?.find(
      (other) =>
        other.id !== rule?.id &&
        other.enabled &&
        claimsKey(other.match_claims) === key,
    );
  return (
    <EditorFrame
      open={open}
      onClose={onClose}
      title={rule ? `Edit ${rule.name}` : `Add a rule to ${issuer.name}`}
      dirty={form.dirty}
      subject={rule ? rule.name : 'the new rule'}
      pending={pending}
      blocked={form.blocked}
      saveLabel={rule ? 'Save rule' : 'Add rule'}
      editing={rule !== null}
      notice={form.notice}
      preview={<RulePreview draft={draft} data={data} />}
      onSave={async (root) => {
        shown.showAll();
        if (hasRuleErrors(errors)) {
          focusFirstError(root);
          return false;
        }
        if (
          draft.mode === 'jit_human' &&
          !(await zeroCaps.confirm(NEW_PRINCIPALS, filledCaps(draft.limits)))
        ) {
          return false;
        }
        form.clearProblem();
        try {
          if (form.record) {
            await update.mutateAsync({
              id: form.record.id,
              revision: form.record.revision,
              body: updateRuleBody(draft, form.record),
            });
            toast.success(`Rule ${draft.name.trim()} saved`);
          } else {
            const body = createRuleBody(draft, issuer);
            await create.mutateAsync(body);
            toast.success(`Rule ${body.name} added`);
          }
          return true;
        } catch (error) {
          if (taken.note(error)) focusFirstError(root);
          else await form.fail(error);
          return false;
        }
      }}
    >
      <RuleFields
        draft={draft}
        onChange={form.change}
        errors={errors}
        shown={shown}
        issuerName={issuer.name}
        principals={data.principalsQuery.data?.principals ?? null}
        disabled={pending}
        nameRequired={rule !== null}
        twin={draft.enabled ? twin?.name : undefined}
        showEnabled={rule === null}
      />
      {zeroCaps.dialog}
    </EditorFrame>
  );
}
