import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { X } from 'lucide-react';
import {
  type ClipboardEvent,
  type KeyboardEvent,
  type PointerEvent,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import {
  type Principal,
  usePrincipals,
  usePrincipalWritePending,
  useUpdatePrincipalCacheKeepalive,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { InspectorGroup } from '../../kit/Inspector';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
import { Button, Drawer, Section, ToggleSwitch } from '../../ui/primitives';
import {
  ConflictNotice,
  changedKeys,
  DraftFooter,
  handOverFocus,
  isEditConflict,
  mergeDraft,
  SaveFailure,
} from '../draft';
import { useSingleWrite } from '../page/accessMutations';
import {
  DURATION_UNITS,
  inUnits,
  SIZE_UNITS,
  UnitNumberField,
} from '../UnitNumberField';
import {
  configOf,
  draftOf,
  type KeepaliveConfig,
  type KeepaliveDraft,
  type NUMBER_KEYS,
  numberProblem,
} from './settingsDraft';

const ADVANCED_KEYS: readonly (keyof KeepaliveDraft)[] = [
  'snapshotBytes',
  'extraTools',
  'treatAmbiguous',
];

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  principal: Principal;
}

const CLASH = 'Also changed somewhere else. Your value is kept.';

export function CacheKeepaliveSettingsDrawer({
  open,
  onOpenChange,
  principal,
}: Props) {
  const update = useUpdatePrincipalCacheKeepalive();
  const once = useSingleWrite(principal.id);
  const formId = useId();
  const principals = usePrincipals(false);
  const saving = update.isPending;
  const busy = usePrincipalWritePending(principal.id) > 0 || saving;
  const formRef = useRef<HTMLFormElement>(null);
  // The record this draft started from; a refetch must not replace it.
  const [base, setBase] = useState(principal);
  const [draft, setDraft] = useState<KeepaliveDraft>(() => draftOf(principal));
  const [clashes, setClashes] = useState<readonly (keyof KeepaliveDraft)[]>([]);
  const [conflict, setConflict] = useState(false);
  const [latest, setLatest] = useState<Principal | null>(null);
  const [showErrors, setShowErrors] = useState(false);
  /** How often a field under Advanced has called for attention. */
  const [attention, setAttention] = useState(0);
  const [failure, setFailure] = useState<string | null>(null);

  const restart = (record: Principal) => {
    setBase(record);
    setDraft(draftOf(record));
    setClashes([]);
    setConflict(false);
    setLatest(null);
    setShowErrors(false);
    setFailure(null);
  };

  // biome-ignore lint/correctness/useExhaustiveDependencies: open and id define one editing session
  useEffect(() => {
    if (!open) return;
    restart(principal);
    setAttention(0);
  }, [open, principal.id]);

  const dirty = open && changedKeys(draftOf(base), draft).length > 0;
  const guard = useDirtyGuard({ dirty });
  const close = () => {
    if (saving) return;
    guard.guardClose(() => onOpenChange(false));
  };
  useOverlayHistory(open, close);
  const set = (patch: Partial<KeepaliveDraft>) =>
    setDraft((current) => ({ ...current, ...patch }));

  const numberField = (key: (typeof NUMBER_KEYS)[number]) => {
    const value = draft[key];
    const problem = numberProblem(draft, key);
    return {
      value,
      onChange: (next: number | null) =>
        set({ [key]: next } as Partial<KeepaliveDraft>),
      disabled: busy,
      error:
        problem && (showErrors || value !== null)
          ? problem
          : clashes.includes(key)
            ? CLASH
            : null,
    };
  };

  const save = () => {
    if (busy || conflict || !dirty) return;
    const config = configOf(draft, base.cache_keepalive);
    if (!config) {
      setShowErrors(true);
      if (numberProblem(draft, 'snapshotBytes')) setAttention((n) => n + 1);
      requestAnimationFrame(() =>
        formRef.current
          ?.querySelector<HTMLElement>('[aria-invalid="true"]')
          ?.focus(),
      );
      return;
    }
    setFailure(null);
    once(() => write(config));
  };
  const write = (config: KeepaliveConfig) =>
    update.mutate(
      {
        id: principal.id,
        expected_revision: base.revision,
        cache_keepalive: config,
      },
      {
        onSuccess: () => {
          toast.success(`Cache keepalive settings saved for ${principal.name}`);
          guard.release();
          onOpenChange(false);
        },
        onError: (error) => {
          if (!isEditConflict(error)) {
            setFailure(error.message);
            return;
          }
          setConflict(true);
          void principals.refetch().then((result) => {
            const record = result.data?.principals.find(
              (item) => item.id === principal.id,
            );
            if (record) setLatest(record);
          });
        },
      },
    );

  const keepMine = () => {
    if (!latest) return;
    const merged = mergeDraft({
      base: draftOf(base),
      mine: draft,
      latest: draftOf(latest),
    });
    restart(latest);
    setDraft(merged.draft);
    setClashes(merged.clashes);
    if (merged.clashes.some((key) => ADVANCED_KEYS.includes(key))) {
      setAttention((n) => n + 1);
    }
  };

  return (
    <>
      <Drawer
        open={open}
        onOpenChange={(next) => (next ? onOpenChange(true) : close())}
        title="Cache keepalive settings"
        description={principal.name}
        width="lg"
        footer={
          <DraftFooter
            dirty={dirty}
            saving={saving}
            disabled={busy || conflict}
            left={
              dirty && !conflict ? (
                <Button
                  variant="ghost"
                  disabled={busy}
                  onClick={(event) => {
                    handOverFocus(event.currentTarget);
                    restart(base);
                  }}
                >
                  Reset
                </Button>
              ) : null
            }
            onCancel={() => onOpenChange(false)}
            form={formId}
          />
        }
      >
        <form
          id={formId}
          ref={formRef}
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            save();
          }}
        >
          <fieldset
            aria-busy={saving}
            disabled={busy}
            className="flex min-w-0 flex-col gap-8 px-4 py-5"
            data-testid="cache-keepalive-settings-form"
          >
            {conflict ? (
              <ConflictNotice
                subject={principal.name}
                ready={latest !== null}
                onKeep={keepMine}
                onDiscard={() => latest && restart(latest)}
              />
            ) : null}
            {failure ? (
              <SaveFailure title="The settings were not saved">
                {failure}
              </SaveFailure>
            ) : null}

            <ToggleSwitch
              role="switch"
              className="-my-2.5"
              label="Keep idle caches alive"
              aria-label="Keep idle caches alive"
              description={clashes.includes('enabled') ? CLASH : undefined}
              checked={draft.enabled}
              onChange={(event) => set({ enabled: event.target.checked })}
              disabled={busy}
            />

            <Section title="When to renew">
              <div className="flex flex-col gap-5">
                <UnitNumberField
                  label="5- and 30-minute caches: renew before expiry"
                  units={DURATION_UNITS}
                  {...numberField('lead5m')}
                />
                <UnitNumberField
                  label="1-hour caches: renew before expiry"
                  units={DURATION_UNITS}
                  {...numberField('lead1h')}
                />
              </div>
            </Section>

            <Section title="When to stop">
              <div className="flex flex-col gap-5">
                <UnitNumberField
                  label="Most renewals per session"
                  {...numberField('maxRenewals')}
                />
                <UnitNumberField
                  label="Longest time to keep a session warm"
                  units={DURATION_UNITS}
                  {...numberField('maxDuration')}
                />
              </div>
            </Section>

            <Section title="OpenAI">
              <ToggleSwitch
                role="switch"
                className="-my-2.5"
                label="Renew OpenAI Responses caches"
                aria-label="Renew OpenAI Responses caches"
                description={
                  clashes.includes('openaiResponses')
                    ? CLASH
                    : 'GPT-5.6 and later, 30-minute caches only.'
                }
                checked={draft.openaiResponses}
                onChange={(event) =>
                  set({ openaiResponses: event.target.checked })
                }
                disabled={busy}
              />
            </Section>

            <div className="border-t border-subtle">
              <InspectorGroup
                // Opens again each time a field in it needs attention.
                key={attention}
                defaultOpen={attention > 0}
                title="Advanced"
                summary={[
                  draft.snapshotBytes === null
                    ? null
                    : `Requests up to ${inUnits(draft.snapshotBytes, SIZE_UNITS)}`,
                  draft.extraTools.length > 0
                    ? `${draft.extraTools.length} extra ${draft.extraTools.length === 1 ? 'tool' : 'tools'}`
                    : null,
                ]
                  .filter(Boolean)
                  .join(', ')}
              >
                <div className="flex flex-col gap-6 pt-2">
                  <UnitNumberField
                    label="Largest request to keep a copy of"
                    hint="Larger requests are not renewed."
                    units={SIZE_UNITS}
                    {...numberField('snapshotBytes')}
                  />
                  <ToolList
                    tools={draft.extraTools}
                    onChange={(extraTools) => set({ extraTools })}
                    disabled={busy}
                    clash={clashes.includes('extraTools')}
                  />
                  <ToggleSwitch
                    role="switch"
                    className="-my-2.5"
                    label="Treat a finished turn as unclear"
                    aria-label="Treat a finished turn as unclear"
                    description={
                      clashes.includes('treatAmbiguous')
                        ? CLASH
                        : 'A turn without a tool call then does not count as waiting.'
                    }
                    checked={draft.treatAmbiguous}
                    onChange={(event) =>
                      set({ treatAmbiguous: event.target.checked })
                    }
                    disabled={busy}
                  />
                </div>
              </InspectorGroup>
            </div>
          </fieldset>
        </form>
      </Drawer>
      <DirtyGuardDialog
        guard={guard}
        subject={`the keepalive settings of ${principal.name}`}
      />
    </>
  );
}

/** Tool names as removable chips; Enter, a comma or leaving the field adds. */
function ToolList({
  tools,
  onChange,
  disabled,
  clash,
}: {
  tools: string[];
  onChange: (tools: string[]) => void;
  disabled: boolean;
  clash: boolean;
}) {
  const id = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const [typed, setTyped] = useState('');
  const add = (text: string) => {
    const names = text.split(/[,\r\n]+/).map((name) => name.trim());
    const known = new Set(tools);
    const added = [...new Set(names)].filter(
      (name) => name !== '' && !known.has(name),
    );
    if (added.length > 0) onChange([...tools, ...added]);
    setTyped('');
  };
  // A text field drops pasted line breaks, so a list is split before it lands.
  const onPaste = (event: ClipboardEvent<HTMLInputElement>) => {
    const pasted = event.clipboardData.getData('text');
    if (!/[,\r\n]/.test(pasted)) return;
    event.preventDefault();
    const { value, selectionStart, selectionEnd } = event.currentTarget;
    add(
      value.slice(0, selectionStart ?? value.length) +
        pasted +
        value.slice(selectionEnd ?? value.length),
    );
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault();
      add(typed);
    }
  };
  // The whole frame is the touch target of the input.
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if ((event.target as HTMLElement).closest('input, button')) return;
    event.preventDefault();
    inputRef.current?.focus();
  };
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-label text-text-muted">
        More tools that wait for a person
      </label>
      <div
        onPointerDown={onPointerDown}
        className="flex min-h-8 cursor-text flex-wrap items-center gap-1.5 rounded-sm border border-subtle-strong bg-input-bg px-1.5 py-1 focus-within:outline-2 focus-within:outline-accent focus-within:outline-offset-2 max-lg:min-h-11"
      >
        {tools.map((tool) => (
          <span
            key={tool}
            className="inline-flex min-h-6 min-w-0 items-center rounded-xs bg-raise-2 pl-2 font-mono text-data text-text [overflow-wrap:anywhere] max-lg:min-h-8"
          >
            {tool}
            <SdkButton
              type="button"
              aria-label={`Remove ${tool}`}
              disabled={disabled}
              onClick={() => {
                onChange(tools.filter((item) => item !== tool));
                inputRef.current?.focus();
              }}
              className="relative inline-flex size-6 shrink-0 items-center justify-center rounded-xs text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-1 disabled:control-disabled max-lg:size-8 max-lg:before:absolute max-lg:before:-inset-1.5 max-lg:before:content-['']"
            >
              <X className="size-3.5" strokeWidth={1.75} aria-hidden="true" />
            </SdkButton>
          </span>
        ))}
        <Input
          ref={inputRef}
          id={id}
          type="text"
          autoCapitalize="none"
          spellCheck={false}
          value={typed}
          onChange={(event) => setTyped(event.target.value)}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          onBlur={() => add(typed)}
          disabled={disabled}
          aria-describedby={`${id}-hint`}
          className="min-w-28 flex-1 bg-transparent px-1 text-body text-text outline-none placeholder:text-text-faint max-lg:h-9"
        />
      </div>
      <p id={`${id}-hint`} className="text-body-sm text-text-faint">
        {clash ? CLASH : 'Press Enter to add.'}
      </p>
    </div>
  );
}
