import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { X } from 'lucide-react';
import {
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
import { Button, Drawer, Section, ToggleSwitch } from '../../ui/primitives';
import {
  ConflictNotice,
  changedKeys,
  DraftFooter,
  isEditConflict,
  mergeDraft,
  SaveFailure,
} from '../draft';
import {
  DURATION_UNITS,
  inUnits,
  SIZE_UNITS,
  UnitNumberField,
} from '../UnitNumberField';
import {
  configOf,
  draftOf,
  type KeepaliveDraft,
  type NUMBER_KEYS,
} from './settingsDraft';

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
  const principals = usePrincipals(false);
  const saving = update.isPending;
  const busy = usePrincipalWritePending(principal.id) > 0 || saving;
  const formRef = useRef<HTMLFieldSetElement>(null);
  // The record this draft started from; a refetch must not replace it.
  const [base, setBase] = useState(principal);
  const [draft, setDraft] = useState<KeepaliveDraft>(() => draftOf(principal));
  const [clashes, setClashes] = useState<readonly (keyof KeepaliveDraft)[]>([]);
  const [conflict, setConflict] = useState(false);
  const [latest, setLatest] = useState<Principal | null>(null);
  const [showErrors, setShowErrors] = useState(false);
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
    if (open) restart(principal);
  }, [open, principal.id]);

  const dirty = open && changedKeys(draftOf(base), draft).length > 0;
  const guard = useDirtyGuard({ dirty });
  const close = () => {
    if (saving) return;
    guard.guardClose(() => onOpenChange(false));
  };
  const set = (patch: Partial<KeepaliveDraft>) =>
    setDraft((current) => ({ ...current, ...patch }));

  const numberField = (key: (typeof NUMBER_KEYS)[number]) => {
    const value = draft[key];
    return {
      value,
      onChange: (next: number | null) =>
        set({ [key]: next } as Partial<KeepaliveDraft>),
      disabled: busy,
      error:
        showErrors && !(value !== null && value >= 0)
          ? 'Enter a number, 0 or more.'
          : clashes.includes(key)
            ? CLASH
            : null,
    };
  };

  const save = () => {
    if (busy || conflict) return;
    const config = configOf(draft, base.cache_keepalive);
    if (!config) {
      setShowErrors(true);
      requestAnimationFrame(() =>
        formRef.current
          ?.querySelector<HTMLElement>('[aria-invalid="true"]')
          ?.focus(),
      );
      return;
    }
    setFailure(null);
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
  };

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
                  onClick={() => restart(base)}
                >
                  Reset
                </Button>
              ) : null
            }
            onCancel={close}
            onSave={save}
          />
        }
      >
        <fieldset
          ref={formRef}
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
            description={
              clashes.includes('enabled')
                ? CLASH
                : 'Renews a prompt cache shortly before it expires, so the next message still reads from it.'
            }
            aria-label="Cache keepalive enabled"
            checked={draft.enabled}
            onChange={(event) => set({ enabled: event.target.checked })}
            disabled={busy}
          />

          <Section title="When to renew">
            <div className="flex flex-col gap-5">
              <UnitNumberField
                label="Short caches: renew this long before expiry"
                hint="Anthropic 5-minute and OpenAI 30-minute caches."
                units={DURATION_UNITS}
                {...numberField('lead5m')}
              />
              <UnitNumberField
                label="1-hour caches: renew this long before expiry"
                hint="Anthropic 1-hour caches. OpenAI 12-hour retention is recorded, never renewed."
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
              description={
                clashes.includes('openaiResponses')
                  ? CLASH
                  : 'GPT-5.6 and later. Renews 30-minute caches; 12-hour retention is only tracked.'
              }
              aria-label="OpenAI Responses GPT-5.6+ keepalive"
              checked={draft.openaiResponses}
              onChange={(event) =>
                set({ openaiResponses: event.target.checked })
              }
              disabled={busy}
            />
          </Section>

          <div className="border-t border-subtle">
            <InspectorGroup
              // Reopened when a field in it needs attention.
              key={
                (showErrors && draft.snapshotBytes === null) ||
                clashes.some((key) =>
                  ['snapshotBytes', 'extraTools', 'treatAmbiguous'].includes(
                    key,
                  ),
                )
                  ? 'attention'
                  : 'quiet'
              }
              defaultOpen={
                (showErrors && draft.snapshotBytes === null) ||
                clashes.length > 0
              }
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
                  hint="Renewing needs a copy of the request. Sessions with larger requests are not renewed."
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
                  description={
                    clashes.includes('treatAmbiguous')
                      ? CLASH
                      : 'A turn that ends without a tool call no longer counts as waiting for the user. Config key: treat_end_turn_as_ambiguous.'
                  }
                  aria-label="Treat end of turn as ambiguous"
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
  const add = () => {
    const name = typed.trim();
    if (!name) return;
    if (!tools.includes(name)) onChange([...tools, name]);
    setTyped('');
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault();
      add();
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
        Extra tools that wait for the user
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
          onBlur={add}
          disabled={disabled}
          aria-describedby={`${id}-hint`}
          className="min-w-28 flex-1 bg-transparent px-1 text-body text-text outline-none placeholder:text-text-faint max-lg:h-9"
        />
      </div>
      <p id={`${id}-hint`} className="text-body-sm text-text-faint">
        {clash
          ? CLASH
          : 'After these tools the session counts as waiting for a person. Press Enter to add a name.'}
      </p>
    </div>
  );
}
