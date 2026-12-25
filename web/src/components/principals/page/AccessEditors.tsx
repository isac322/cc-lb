import { useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { useNumbers } from '../../../lib/numbers';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  providerOf,
} from '../../../lib/providers';
import {
  type Principal,
  type Upstream,
  usePrincipalWritePending,
  useSetAllowedModels,
  useUpdatePrincipalDefaultLimits,
  useUpstreams,
} from '../../../lib/queries';
import { isServing } from '../../../lib/upstreamState';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { ENTITY_LIST_TOOLBAR_MIN_ITEMS } from '../../ui/EntityList';
import { CheckboxInput } from '../../ui/NativeControls';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { Button, Notice, Skeleton } from '../../ui/primitives';
import { SearchInput } from '../../ui/SearchInput';
import { UpstreamType } from '../../ui/UpstreamType';
import {
  BLANK_CAP,
  type CapDraft,
  capsReady,
  filledCaps,
  focusCapProblem,
  LimitsEditor,
} from '../LimitsEditor';
import { useZeroCapConfirm } from '../ZeroCapConfirm';
import {
  AccessForm,
  type AccessMode,
  AccessModeChoice,
  FieldProblem,
  useAccessDraft,
} from './AccessForm';
import {
  saveErrorText,
  useRefreshOnConflict,
  useSetAllowedUpstreams,
  useSingleWrite,
} from './accessMutations';
import { CurrentUse } from './CapUse';
import { ModelPicker, useSeenModels } from './ModelPicker';
import {
  CAP_RULE,
  capSentence,
  joinWords,
  modelEntryCovers,
  plural,
  sameCaps,
  sameList,
} from './model';
import { upstreamCondition } from './NameList';

export interface AccessEditorProps {
  principal: Principal;
  /** Tells the page's unsaved-work guard. */
  onDirty: (dirty: boolean) => void;
  /** Leaves the editor at once; only Escape and leaving the page ask. */
  onCancel: () => void;
  onSaved: () => void;
}

interface Restriction {
  mode: AccessMode;
  items: string[];
}

// Two drafts that would be saved as the same list are the same draft.
const sameRestriction = (a: Restriction, b: Restriction) =>
  a.mode === b.mode && (a.mode === 'any' || sameList(a.items, b.items));

const toRestriction = (items: string[]): Restriction => ({
  mode: items.length > 0 ? 'selected' : 'any',
  items,
});

export function ModelsEditor({
  principal,
  onDirty,
  onCancel,
  onSaved,
}: AccessEditorProps) {
  const numbers = useNumbers();
  const save = useSetAllowedModels();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  const writing = usePrincipalWritePending(principal.id) > 0;
  const seen = useSeenModels(principal.id);
  const { draft, setDraft, dirty, conflict, keepMine } = useAccessDraft({
    current: toRestriction(principal.allowed_models),
    same: sameRestriction,
    onDirty,
  });
  const [missing, setMissing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const problemId = useId();

  // Traffic that is served today and that the chosen list would refuse.
  const allowedNow = (model: string) =>
    principal.allowed_models.length === 0 ||
    principal.allowed_models.some((entry) => modelEntryCovers(entry, model));
  const refused =
    draft.mode === 'selected' && draft.items.length > 0
      ? [...seen.own].filter(
          ([model]) =>
            allowedNow(model) &&
            !draft.items.some((entry) => modelEntryCovers(entry, model)),
        )
      : [];

  const write = () => {
    const models = draft.mode === 'any' ? [] : draft.items;
    save.mutate(
      {
        id: principal.id,
        models,
        expected_revision: principal.revision,
      },
      {
        onSuccess: () => {
          toast.success(
            models.length === 0
              ? `${principal.name} can use any model`
              : `${principal.name} can use ${plural(numbers, models.length, 'selected model')}`,
          );
          onSaved();
        },
        onError: refresh,
      },
    );
  };
  const submit = () => {
    if (draft.mode === 'selected' && draft.items.length === 0) {
      setMissing(true);
      inputRef.current?.focus();
      return;
    }
    // Dropping the restriction widens access: say so first.
    if (draft.mode === 'any' && principal.allowed_models.length > 0) {
      save.reset();
      setConfirming(true);
      return;
    }
    once(write);
  };

  return (
    <AccessForm
      subject="The model list"
      latest={
        principal.allowed_models.length === 0
          ? 'any model'
          : principal.allowed_models.join(', ')
      }
      conflict={conflict}
      error={save.error && !confirming ? saveErrorText(save.error) : undefined}
      saving={save.isPending}
      locked={writing && !save.isPending}
      unchanged={!dirty}
      onKeepMine={keepMine}
      onCancel={onCancel}
      onSubmit={submit}
    >
      <AccessModeChoice
        legend="Models it can use"
        mode={draft.mode}
        disabled={save.isPending}
        onChange={(mode) => {
          setMissing(false);
          setDraft({ ...draft, mode });
        }}
        options={[
          {
            mode: 'any',
            label: 'Any model',
            hint: 'including models added later',
          },
          {
            mode: 'selected',
            label: 'Only selected',
          },
        ]}
      />
      {draft.mode === 'selected' ? (
        <div className="flex flex-col gap-3 @xl:pl-6.5">
          <ModelPicker
            value={draft.items}
            onChange={(items) => {
              setMissing(false);
              setDraft({ ...draft, items });
            }}
            seen={seen}
            disabled={save.isPending}
            invalid={missing}
            describedBy={missing ? problemId : undefined}
            inputRef={inputRef}
          />
          {missing ? (
            <FieldProblem id={problemId}>
              Select at least one model, or choose Any model.
            </FieldProblem>
          ) : null}
          {refused.length > 0 ? (
            <Notice tone="warning" title="Models in use would be refused">
              In the last 7 days {principal.name} also used{' '}
              {joinWords(
                refused.map(
                  ([model, count]) =>
                    `${model} (${plural(numbers, count, 'request')})`,
                ),
              )}
              .
            </Notice>
          ) : null}
        </div>
      ) : null}
      <ImpactDialog
        open={confirming}
        tone="neutral"
        title={`Let ${principal.name} use any model?`}
        stops={[
          `The list of ${plural(numbers, principal.allowed_models.length, 'model')} is removed.`,
        ]}
        confirmLabel="Allow any model"
        pending={save.isPending}
        error={save.error ? saveErrorText(save.error) : undefined}
        onCancel={() => {
          save.reset();
          setConfirming(false);
        }}
        onConfirm={() => once(write)}
      />
    </AccessForm>
  );
}

export function UpstreamsEditor({
  principal,
  onDirty,
  onCancel,
  onSaved,
}: AccessEditorProps) {
  const numbers = useNumbers();
  const save = useSetAllowedUpstreams();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  const writing = usePrincipalWritePending(principal.id) > 0;
  const inventory = useUpstreams();
  const { draft, setDraft, dirty, conflict, keepMine } = useAccessDraft({
    current: toRestriction(principal.allowed_upstreams),
    same: sameRestriction,
    onDirty,
  });
  const [missing, setMissing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const problemId = useId();
  const upstreams = [...(inventory.data?.upstreams ?? [])].sort(
    (a, b) =>
      PROVIDER_FAMILIES.indexOf(providerOf(a.kind)) -
        PROVIDER_FAMILIES.indexOf(providerOf(b.kind)) ||
      a.name.localeCompare(b.name, undefined, { numeric: true }),
  );
  const pickerRef = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState('');
  const needle = query.trim().toLowerCase();
  const visible = upstreams.filter(({ name, kind }) =>
    `${name} ${PROVIDER_LABELS[providerOf(kind)]}`
      .toLowerCase()
      .includes(needle),
  );
  // Removed upstreams stay listed until they are unticked.
  const [gone] = useState(principal.allowed_upstreams);
  const unknown =
    inventory.data === undefined
      ? []
      : gone.filter((id) => !upstreams.some((upstream) => upstream.id === id));
  const { byId: states } = useUpstreamStates();
  const serves = (upstream: Upstream) => {
    const state = states.get(upstream.id);
    return upstream.enabled !== false && !(state && isServing(state) === false);
  };
  const noneServes =
    draft.mode === 'selected' &&
    draft.items.length > 0 &&
    inventory.data !== undefined &&
    !upstreams.some(
      (upstream) => draft.items.includes(upstream.id) && serves(upstream),
    );

  const write = () => {
    const items = draft.mode === 'any' ? [] : draft.items;
    save.mutate(
      {
        id: principal.id,
        upstreams: items,
        expected_revision: principal.revision,
      },
      {
        onSuccess: () => {
          toast.success(
            items.length === 0
              ? `${principal.name} runs on all upstreams`
              : `${principal.name} runs on ${plural(numbers, items.length, 'selected upstream')}`,
          );
          onSaved();
        },
        onError: refresh,
      },
    );
  };
  const submit = () => {
    if (draft.mode === 'selected' && draft.items.length === 0) {
      setMissing(true);
      const find = (selector: string) =>
        pickerRef.current?.querySelector<HTMLElement>(selector);
      (find('input[type="checkbox"]') ?? find('input'))?.focus();
      return;
    }
    if (
      noneServes ||
      (draft.mode === 'any' && principal.allowed_upstreams.length > 0)
    ) {
      save.reset();
      setConfirming(true);
      return;
    }
    once(write);
  };
  const toggle = (id: string) => {
    setMissing(false);
    setDraft({
      ...draft,
      items: draft.items.includes(id)
        ? draft.items.filter((item) => item !== id)
        : [...draft.items, id],
    });
  };

  return (
    <AccessForm
      subject="The upstream list"
      latest={
        principal.allowed_upstreams.length === 0
          ? 'all upstreams'
          : principal.allowed_upstreams
              .map(
                (id) =>
                  upstreams.find((upstream) => upstream.id === id)?.name ?? id,
              )
              .join(', ')
      }
      conflict={conflict}
      error={save.error && !confirming ? saveErrorText(save.error) : undefined}
      saving={save.isPending}
      locked={writing && !save.isPending}
      unchanged={!dirty}
      onKeepMine={keepMine}
      onCancel={onCancel}
      onSubmit={submit}
    >
      <AccessModeChoice
        legend="Upstreams it runs on"
        mode={draft.mode}
        disabled={save.isPending}
        onChange={(mode) => {
          setMissing(false);
          setDraft({ ...draft, mode });
        }}
        options={[
          {
            mode: 'any',
            label: 'All upstreams',
            hint: 'including upstreams added later',
          },
          {
            mode: 'selected',
            label: 'Only selected',
          },
        ]}
      />
      {draft.mode === 'selected' ? (
        <div ref={pickerRef} className="flex flex-col gap-3 @xl:pl-6.5">
          {upstreams.length >= ENTITY_LIST_TOOLBAR_MIN_ITEMS ? (
            <SearchInput
              aria-label="Search upstreams"
              placeholder="Search"
              className="max-w-form"
              value={query}
              disabled={save.isPending}
              onValueChange={setQuery}
              onKeyDown={(event) => {
                // It must not save the form.
                if (event.key === 'Enter') event.preventDefault();
              }}
            />
          ) : null}
          {inventory.data === undefined ? (
            inventory.isPending ? (
              <div aria-busy="true" className="flex flex-col gap-3 py-2">
                <Skeleton className="h-4 w-56" />
                <Skeleton className="h-4 w-48" />
                <Skeleton className="h-4 w-52" />
              </div>
            ) : (
              <Notice
                tone="danger"
                title="Could not load upstreams"
                action={
                  <Button onClick={() => void inventory.refetch()}>
                    Retry
                  </Button>
                }
              />
            )
          ) : (
            <fieldset
              disabled={save.isPending}
              aria-describedby={missing ? problemId : undefined}
              className="grid min-w-0 grid-cols-1 gap-x-6 @2xl:grid-cols-2"
            >
              <legend className="sr-only">Upstreams it may use</legend>
              {visible.map((upstream) => {
                const provider = providerOf(upstream.kind);
                return (
                  <label
                    key={upstream.id}
                    className="flex min-h-11 cursor-pointer items-center gap-2.5 py-1 lg:min-h-8"
                  >
                    <CheckboxInput
                      className="size-4 shrink-0 cursor-pointer accent-accent"
                      checked={draft.items.includes(upstream.id)}
                      onChange={() => toggle(upstream.id)}
                    />
                    <span className="flex text-text-muted">
                      <ProviderLogo
                        provider={provider}
                        title={PROVIDER_LABELS[provider]}
                      />
                    </span>
                    <span className="min-w-0 text-body text-text">
                      <span className="flex flex-wrap items-baseline gap-x-2">
                        <span className="min-w-0 wrap-anywhere">
                          {upstream.name}
                        </span>
                        {upstreamCondition(states.get(upstream.id))}
                      </span>
                      <UpstreamType upstream={upstream} />
                    </span>
                  </label>
                );
              })}
              {(needle ? [] : unknown).map((id) => (
                <label
                  key={id}
                  className="flex min-h-11 cursor-pointer items-center gap-2.5 py-1 lg:min-h-8"
                >
                  <CheckboxInput
                    className="size-4 shrink-0 cursor-pointer accent-accent"
                    checked={draft.items.includes(id)}
                    onChange={() => toggle(id)}
                  />
                  <span className="min-w-0 text-body text-text-muted wrap-anywhere">
                    Removed upstream{' '}
                    <span className="font-mono text-data">{id}</span>
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          {needle && visible.length === 0 ? (
            <p role="status" className="text-body-sm text-text-muted">
              No upstreams match “{query.trim()}”
            </p>
          ) : null}
          {missing ? (
            <FieldProblem id={problemId}>
              Select at least one upstream, or choose All upstreams.
            </FieldProblem>
          ) : null}
          {noneServes ? (
            <Notice tone="warning" title="None of these can serve now" />
          ) : null}
        </div>
      ) : null}
      <ImpactDialog
        open={confirming}
        tone={noneServes ? 'danger' : 'neutral'}
        title={
          noneServes
            ? `Leave ${principal.name} without a serving upstream?`
            : `Let ${principal.name} run on all upstreams?`
        }
        stops={
          noneServes
            ? [
                'Its requests fail as soon as this is saved.',
                `${joinWords(
                  upstreams
                    .filter((upstream) => draft.items.includes(upstream.id))
                    .map((upstream) => upstream.name)
                    .concat(
                      unknown
                        .filter((id) => draft.items.includes(id))
                        .map(() => 'a removed upstream'),
                    ),
                )} ${draft.items.length === 1 ? 'does' : 'do'} not serve now.`,
              ]
            : [
                `The list of ${plural(numbers, principal.allowed_upstreams.length, 'upstream')} is removed.`,
              ]
        }
        confirmLabel={noneServes ? 'Save anyway' : 'Allow all upstreams'}
        pending={save.isPending}
        error={save.error ? saveErrorText(save.error) : undefined}
        onCancel={() => {
          save.reset();
          setConfirming(false);
        }}
        onConfirm={() => once(write)}
      />
    </AccessForm>
  );
}

// A cap without an amount is not a change yet, so leaving it asks nothing.
const sameCapDrafts = (a: readonly CapDraft[], b: readonly CapDraft[]) =>
  sameCaps(filledCaps(a), filledCaps(b));

export function CapsEditor({
  principal,
  usedBy,
  onDirty,
  onCancel,
  onSaved,
}: AccessEditorProps & {
  /** Whose use is summed: "all keys together"; undefined for just one. */
  usedBy: string | undefined;
}) {
  const numbers = useNumbers();
  const save = useUpdatePrincipalDefaultLimits();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  const writing = usePrincipalWritePending(principal.id) > 0;
  const [opened] = useState<readonly CapDraft[]>(
    principal.default_limits.length > 0
      ? principal.default_limits
      : [BLANK_CAP],
  );
  const { draft, setDraft, dirty, conflict, keepMine } = useAccessDraft<
    readonly CapDraft[]
  >({
    current: principal.default_limits,
    initial: opened,
    same: sameCapDrafts,
    onDirty,
  });
  const [confirming, setConfirming] = useState(false);
  const [showBlank, setShowBlank] = useState(false);
  const editorRef = useRef<HTMLDivElement>(null);
  const zeroCaps = useZeroCapConfirm();
  const blocking = draft.some((cap) => cap.cap_micros === 0);
  const sentences = principal.default_limits
    .map((cap) => capSentence(cap, numbers))
    .join('; ');

  const write = () =>
    save.mutate(
      {
        id: principal.id,
        default_limits: filledCaps(draft),
        expected_revision: principal.revision,
      },
      {
        onSuccess: () => {
          toast.success(
            draft.length === 0
              ? `${principal.name} has no caps`
              : `${principal.name} has ${plural(numbers, draft.length, 'cap')}`,
          );
          onSaved();
        },
        onError: refresh,
      },
    );
  const submit = async () => {
    if (!capsReady(draft)) {
      setShowBlank(true);
      focusCapProblem(editorRef.current);
      return;
    }
    if (!dirty) return onCancel();
    if (draft.length === 0) {
      save.reset();
      setConfirming(true);
      return;
    }
    if (await zeroCaps.confirm(principal.name, filledCaps(draft))) once(write);
  };

  return (
    <AccessForm
      subject="The list of caps"
      latest={sentences || 'no caps'}
      conflict={conflict}
      error={save.error && !confirming ? saveErrorText(save.error) : undefined}
      saving={save.isPending}
      locked={writing && !save.isPending}
      // A cap still being typed can be sent, to hear what it lacks.
      unchanged={!dirty && JSON.stringify(draft) === JSON.stringify(opened)}
      onKeepMine={keepMine}
      onCancel={onCancel}
      onSubmit={() => void submit()}
    >
      <p className="pt-1 text-body text-text-muted">
        {draft.length === 0 ? 'No caps' : CAP_RULE}
      </p>
      <div ref={editorRef}>
        <LimitsEditor
          autoFocus
          value={draft}
          onChange={(next) => {
            setShowBlank(false);
            setDraft(next);
          }}
          disabled={save.isPending}
          showBlank={showBlank}
          renderUse={(cap) => (
            <CurrentUse cap={cap} principalId={principal.id} usedBy={usedBy} />
          )}
        />
      </div>
      {blocking ? (
        <Notice tone="warning">
          A cap of 0 refuses every request it applies to.
        </Notice>
      ) : null}
      {zeroCaps.dialog}
      <ImpactDialog
        open={confirming}
        tone="neutral"
        title={`Remove all caps from ${principal.name}?`}
        stops={[`No longer applied: ${sentences}.`]}
        confirmLabel="Remove all caps"
        pending={save.isPending}
        error={save.error ? saveErrorText(save.error) : undefined}
        onCancel={() => {
          save.reset();
          setConfirming(false);
        }}
        onConfirm={() => once(write)}
      />
    </AccessForm>
  );
}
