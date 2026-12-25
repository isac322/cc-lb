import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import type {
  OpenaiOauthCompatOverride,
  OpenaiOauthCompatPolicy,
  Principal,
} from '../../../lib/queries';
import {
  useConfigEditor,
  usePrincipals,
  usePrincipalWritePending,
  useUpdatePrincipalOpenaiOauthCompat,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { InspectorGroup } from '../../kit/Inspector';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
import { ValueRow } from '../../kit/ValueRow';
import { ChoiceRows } from '../../plugins/slots/ChainPath';
import { LoadFailure } from '../../ui/LoadFailure';
import { NoMatches } from '../../ui/NoMatches';
import { Button, ConfirmDialog, Drawer, Section } from '../../ui/primitives';
import { SearchInput } from '../../ui/SearchInput';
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
  COMPAT_GROUPS,
  type CompatField,
  type CompatKey,
  compatValueLabel,
  copyOverrides,
  countOpenaiOauthCompatOverrides,
  FIELDS,
  openaiCompatSummary,
  SERVER_DEFAULTS,
} from './fields';

const INHERIT = 'inherit';

/** What cc-lb does with OpenAI options a ChatGPT subscription cannot take. */
export function OpenaiOauthCompatDrawer({
  principal,
  open,
  onOpenChange,
}: {
  principal: Principal;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const update = useUpdatePrincipalOpenaiOauthCompat();
  const once = useSingleWrite(principal.id);
  const searchRef = useRef<HTMLInputElement>(null);
  const principals = usePrincipals(false);
  const config = useConfigEditor();
  const saving = update.isPending;
  const [base, setBase] = useState(principal);
  const [draft, setDraft] = useState<OpenaiOauthCompatOverride>(() =>
    copyOverrides(principal.openai_oauth_compat),
  );
  const [clashes, setClashes] = useState<readonly CompatKey[]>([]);
  const [conflict, setConflict] = useState(false);
  const [latest, setLatest] = useState<Principal | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [editingKey, setEditingKey] = useState<CompatKey | null>(null);
  const [confirmAudio, setConfirmAudio] = useState(false);

  const restart = (record: Principal) => {
    setBase(record);
    setDraft(copyOverrides(record.openai_oauth_compat));
    setClashes([]);
    setConflict(false);
    setLatest(null);
    setFailure(null);
    setEditingKey(null);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: open and id define one editing session
  useEffect(() => {
    if (!open) return;
    restart(principal);
    setSearch('');
  }, [open, principal.id]);

  const saved = copyOverrides(base.openai_oauth_compat);
  const reported = config.data?.effective_config?.openai_oauth_compat;
  const policyKnown = reported !== null && typeof reported === 'object';
  // Without the server policy the inherited values are unknown: never show
  // built-in defaults as if the server had reported them.
  const policyMissing = !config.isLoading && (config.isError || !policyKnown);
  const policy: OpenaiOauthCompatPolicy = policyKnown
    ? { ...SERVER_DEFAULTS, ...(reported as Partial<OpenaiOauthCompatPolicy>) }
    : SERVER_DEFAULTS;
  const writing = usePrincipalWritePending(principal.id) > 0;
  const busy = saving || writing;
  const locked = busy || conflict || !policyKnown;

  const changed = changedKeys(saved, draft);
  const dirty = open && changed.length > 0;
  const guard = useDirtyGuard({ dirty });
  const close = () => {
    if (saving) return;
    guard.guardClose(() => onOpenChange(false));
  };
  useOverlayHistory(open, close);
  useOverlayHistory(confirmAudio, () => setConfirmAudio(false));

  const setValue = (key: CompatKey, value: string) => {
    if (
      key === 'transcription' &&
      value === 'enabled' &&
      (draft.transcription ?? policy.transcription) !== 'enabled'
    ) {
      setConfirmAudio(true);
      return;
    }
    setDraft((current) => {
      const next = { ...current };
      if (value === INHERIT) delete next[key];
      else next[key] = value as never;
      return next;
    });
  };

  const save = () => {
    if (!dirty || locked) return;
    setFailure(null);
    once(write);
  };
  const write = () =>
    update.mutate(
      {
        id: principal.id,
        expected_revision: base.revision,
        openai_oauth_compat:
          countOpenaiOauthCompatOverrides(draft) > 0 ? draft : null,
      },
      {
        onSuccess: () => {
          toast.success(`OpenAI compatibility of ${principal.name} saved`);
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
    const merged = mergeDraft<OpenaiOauthCompatOverride>({
      base: saved,
      mine: draft,
      latest: copyOverrides(latest.openai_oauth_compat),
    });
    restart(latest);
    setDraft(merged.draft);
    setClashes(merged.clashes);
  };

  const query = search.trim().toLowerCase();
  const matches = (field: CompatField) =>
    !query ||
    `${field.label} ${field.key} ${field.terms ?? ''} ${field.note ?? ''}`
      .toLowerCase()
      .includes(query);
  // Saved overrides lead. A new one stays in its group until it is saved, so
  // no row moves away from under the pointer.
  const overridden = FIELDS.filter((field) => saved[field.key] !== undefined);
  const inherited = FIELDS.filter((field) => saved[field.key] === undefined);
  const shownOverrides = overridden.filter(matches);
  const nothingFound = query !== '' && !FIELDS.some(matches);

  const row = (field: CompatField) => {
    const { key, label, note, values } = field;
    const override = draft[key] as string | undefined;
    const inheritedLabel = policyKnown
      ? compatValueLabel(policy[key])
      : 'unknown';
    const isChanged = changed.includes(key);
    const editing = editingKey === key && !locked;
    const notes = [
      override !== undefined && policyKnown
        ? `server default: ${inheritedLabel}`
        : null,
      isChanged ? 'not saved yet' : null,
      clashes.includes(key) ? 'also changed somewhere else' : null,
    ].filter(Boolean);
    const audioWarning =
      key === 'transcription' &&
      (override ?? (policyKnown ? policy.transcription : null)) === 'enabled';
    return (
      <ValueRow
        key={key}
        data-testid={`openai-oauth-compat-row-${key}`}
        label={label}
        value={
          override !== undefined ? compatValueLabel(override) : inheritedLabel
        }
        note={
          editing ? undefined : audioWarning ? (
            <>
              {notes.length > 0 ? `${notes.join(', ')}. ` : null}
              <span className="text-warn-text">
                OpenAI keeps the audio for 30 days.
              </span>
            </>
          ) : (
            notes.join(', ') || undefined
          )
        }
        editLabel={`Edit ${label}`}
        onEdit={locked ? undefined : () => setEditingKey(key)}
        editor={
          editing ? (
            <div data-testid={`openai-oauth-compat-select-${key}`}>
              {note ? (
                <p className="mb-1 max-w-[65ch] text-body-sm text-text-muted">
                  {note}
                </p>
              ) : null}
              <ChoiceRows
                ariaLabel={label}
                value={override ?? INHERIT}
                onChange={(value) => setValue(key, value)}
                options={[
                  {
                    value: INHERIT,
                    name: 'Use the server default',
                    badge: inheritedLabel,
                  },
                  ...values.map((value) => ({
                    value,
                    name: compatValueLabel(value),
                  })),
                ]}
              />
              <Button className="mt-1" onClick={() => setEditingKey(null)}>
                Done
              </Button>
            </div>
          ) : undefined
        }
      />
    );
  };

  return (
    <>
      <Drawer
        open={open}
        onOpenChange={(next) => (next ? onOpenChange(true) : close())}
        width="lg"
        title="OpenAI compatibility"
        description={`${principal.name}: ${openaiCompatSummary(draft).toLowerCase()}`}
        footer={
          <DraftFooter
            dirty={dirty}
            saving={saving}
            disabled={locked}
            left={
              countOpenaiOauthCompatOverrides(draft) > 0 ? (
                <Button
                  variant="ghost"
                  disabled={locked}
                  onClick={(event) => {
                    handOverFocus(event.currentTarget);
                    setDraft({});
                    setEditingKey(null);
                  }}
                >
                  Reset to defaults
                </Button>
              ) : null
            }
            onCancel={() => onOpenChange(false)}
            onSave={save}
          />
        }
      >
        <div
          className="flex flex-col gap-6 px-4 py-5"
          data-testid="openai-oauth-compat-drawer"
          onKeyDown={(event) => {
            const row =
              event.target instanceof Element
                ? event.target.closest('[data-editing]')
                : null;
            if (event.key !== 'Escape' || !row) return;
            // Closes the row first, the drawer second.
            event.preventDefault();
            event.stopPropagation();
            setEditingKey(null);
          }}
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
          {policyMissing ? (
            <div data-testid="openai-oauth-compat-policy-unavailable">
              <LoadFailure
                what="the server defaults"
                error={config.error}
                onRetry={config.refetch}
              />
            </div>
          ) : null}

          <SearchInput
            ref={searchRef}
            aria-label="Search compatibility settings"
            value={search}
            onValueChange={setSearch}
            placeholder={`Search ${FIELDS.length} settings`}
            data-testid="openai-oauth-compat-search"
          />

          {nothingFound ? (
            <NoMatches
              headingLevel={3}
              noun="settings"
              query={search}
              onClear={() => {
                setSearch('');
                searchRef.current?.focus();
              }}
            />
          ) : null}

          {shownOverrides.length > 0 ? (
            <Section title="Overrides">
              <div className="border-t border-subtle">
                {shownOverrides.map(row)}
              </div>
            </Section>
          ) : null}

          {inherited.some(matches) ? (
            <Section
              title={overridden.length > 0 ? 'Everything else' : 'All settings'}
            >
              <div className="border-t border-subtle">
                {COMPAT_GROUPS.map((group) => {
                  const fields = inherited.filter(
                    (field) => field.group === group.id && matches(field),
                  );
                  if (fields.length === 0) return null;
                  const added = fields.filter(
                    (field) => draft[field.key] !== undefined,
                  ).length;
                  return (
                    <InspectorGroup
                      // Searching opens every group with a match.
                      key={`${group.id}-${query ? 'found' : 'browse'}`}
                      defaultOpen={query !== '' || added > 0}
                      title={group.title}
                      summary={
                        added > 0
                          ? `${added} new ${added === 1 ? 'override' : 'overrides'}`
                          : `${fields.length} settings`
                      }
                    >
                      <div className="border-t border-subtle">
                        {fields.map(row)}
                      </div>
                    </InspectorGroup>
                  );
                })}
              </div>
            </Section>
          ) : null}
        </div>
      </Drawer>
      <ConfirmDialog
        open={confirmAudio}
        onOpenChange={setConfirmAudio}
        title={`Turn on audio transcription for ${principal.name}?`}
        description="The upstream keeps submitted audio for 30 days."
        confirmLabel="Turn on transcription"
        onConfirm={() =>
          setDraft((current) => ({ ...current, transcription: 'enabled' }))
        }
      />
      <DirtyGuardDialog
        guard={guard}
        subject={`the compatibility settings of ${principal.name}`}
      />
    </>
  );
}
