import { type ReactNode, useRef } from 'react';
import { toast } from 'sonner';
import type { FederationIssuer, FederationRule } from '../../../lib/api';
import {
  useCreateFederationRule,
  useUpdateFederationIssuer,
  useUpdateFederationRule,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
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
import { IssuerFields } from './IssuerFields';
import { focusFirstError, useShownErrors } from './parts';
import { newRuleFor } from './presets';
import { RuleFields } from './RuleFields';
import { RuleSentence } from './ruleWords';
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
  notice: ReactNode;
  children: ReactNode;
}) {
  const formRef = useRef<HTMLFormElement>(null);
  const guard = useDirtyGuard({
    dirty: open && dirty,
    searchKeys: GUARDED_SEARCH,
  });
  const save = async () => {
    if (pending || blocked) return;
    if (await onSave(formRef.current)) {
      guard.release();
      onClose();
    } else {
      formRef.current
        ?.closest('[role="dialog"]')
        ?.querySelector('[data-editor-notice]')
        ?.scrollIntoView({ block: 'nearest' });
    }
  };
  return (
    <>
      <Drawer
        open={open}
        width="lg"
        title={title}
        description={description}
        onOpenChange={(next, details) => {
          if (next) return;
          if (pending) details.cancel();
          else if (dirty) {
            details.cancel();
            guard.guardClose(onClose);
          } else onClose();
        }}
        footer={
          <>
            {preview ? (
              <div
                className="mb-1 max-h-28 w-full overflow-y-auto"
                aria-live="polite"
              >
                {preview}
              </div>
            ) : null}
            <Button
              disabled={pending}
              onClick={() => guard.guardClose(onClose)}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              loading={pending}
              disabled={blocked}
              onClick={() => void save()}
            >
              {saveLabel}
            </Button>
          </>
        }
      >
        <form
          ref={formRef}
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
          className="flex flex-col gap-6 px-4 py-5"
        >
          {notice ? <div data-editor-notice="">{notice}</div> : null}
          {children}
        </form>
      </Drawer>
      <DirtyGuardDialog guard={guard} subject={subject} />
    </>
  );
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
  const errors = issuerErrors(draft);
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
      notice={form.notice}
      onSave={async (root) => {
        shown.showAll();
        if (Object.values(errors).some(Boolean)) {
          focusFirstError(root);
          return false;
        }
        form.clearProblem();
        try {
          await update.mutateAsync({
            id: issuer.id,
            revision: (record ?? issuer).revision,
            body: issuerBody(draft),
          });
          toast.success(`Saved ${draft.name.trim()}`);
          return true;
        } catch (error) {
          await form.fail(error);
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
  return (
    <RuleSentence
      claims={claimsOf(draft, '…')}
      mode={draft.mode}
      targetId={draft.targetPrincipalId}
      targetName={data.principalNames.get(draft.targetPrincipalId)}
      targetMissing={data.principalsQuery.data !== undefined}
      template={templateOf(draft)}
      ttlSecs={ttlSecs(draft)}
    />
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
  const errors = ruleErrors(draft, {
    audiences: issuer.audiences,
    nameRequired: rule !== null,
    github: issuer.issuer_url.includes('token.actions.githubusercontent.com'),
  });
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
            toast.success(`Saved rule ${draft.name.trim()}`);
          } else {
            const body = createRuleBody(draft, issuer);
            await create.mutateAsync(body);
            toast.success(`Added rule ${body.name}`);
          }
          return true;
        } catch (error) {
          await form.fail(error);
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
