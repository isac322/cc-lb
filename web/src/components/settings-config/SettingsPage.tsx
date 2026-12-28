import { Link } from '@tanstack/react-router';
import { ArrowLeft } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  buildConfigEditorModel,
  classifyConfigLeaf,
  configPathToString,
  configSettingName,
} from '../../lib/configEditorModel';
import { useLocale } from '../../lib/locale';
import { useConfigEditor, useConfigHistory } from '../../lib/queries';
import { useElementWidth } from '../kit/useElementWidth';
import { useShellTitle } from '../layout/shellTitle';
import { LoadFailure } from '../ui/LoadFailure';
import { PermissionState } from '../ui/PermissionState';
import { Button, cx, Notice, SECTION_LINK_CLASS } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { ConfigPlace, ConfigPlaceSkeleton } from './ConfigPlace';
import { DisplaySettings } from './DisplaySettings';
import {
  adoptServerVersion,
  editSettings,
  isBehind,
  isLocallyEdited,
  loadLatestKeepingEdits,
  useSettingsDraft,
} from './draftStore';
import { HistoryBackup } from './HistoryBackup';
import { IssueList, type ListedIssue } from './IssueList';
import { updateSettingsMarker, useRestartPending } from './marker';
import { PlaceHeading } from './PlaceHeading';
import { ProviderCredentials } from './ProviderCredentials';
import { ReviewDialog } from './ReviewDialog';
import { SaveBar } from './SaveBar';
import { SettingsContext, type SettingsContextValue } from './SettingsContext';
import { SettingsNav } from './SettingsNav';
import { SettingsSearch } from './SettingsSearch';
import type { JsonObject } from './schema';
import {
  keepEditedRowInView,
  rememberField,
  useSaveBarRoom,
} from './scrollRoom';
import {
  ADMIN_PROVIDERS_PATH,
  buildGroups,
  CONFIG_PLACES,
  countAwaitingRestart,
  hiddenUrlPaths,
  isConfigPlace,
  isPlace,
  listChanges,
  localError,
  mayOpenPlace,
  OTHER_PLACES,
  type PlaceId,
  pathContains,
  providerErrors,
  reportIssues,
  reportIsValid,
  rowForPath,
  SECRET_PATHS,
  scalarInfo,
  searchSettings,
  secretProblem,
} from './settingRows';
import { useSettingsSave } from './useSettingsSave';

export interface SettingsSearchParams {
  category?: string;
  field?: string;
  q?: string;
}

const FOCUSABLE =
  'input:not([type="hidden"]):not(:disabled), [role="combobox"], button:not(:disabled), a[href]';

/** Moves the keyboard to a setting that is on screen now. */
function focusSetting(path: string): boolean {
  const byPath = (attribute: string) =>
    [...document.querySelectorAll<HTMLElement>(`[${attribute}]`)]
      .filter((element) => {
        const own = element.getAttribute(attribute) ?? '';
        return (
          path === own ||
          path.startsWith(`${own}.`) ||
          path.startsWith(`${own}[`)
        );
      })
      .sort(
        (left, right) =>
          (right.getAttribute(attribute)?.length ?? 0) -
          (left.getAttribute(attribute)?.length ?? 0),
      )[0];
  const row = byPath('data-config-path');
  if (!row) return false;
  const field = byPath('data-field-path');
  const target =
    field && row.contains(field)
      ? field
      : (row.querySelector<HTMLElement>(FOCUSABLE) ?? row);
  row.scrollIntoView({
    block: row.clientHeight > window.innerHeight / 2 ? 'start' : 'center',
  });
  target.focus({ preventScroll: true });
  return true;
}

/** The title of the open place, or of the page while no place is shown. */
function focusTitle() {
  for (const id of ['settings-place-title', 'page-title']) {
    const title = document.getElementById(id);
    title?.focus({ preventScroll: true });
    if (title && document.activeElement === title) return;
  }
}

export function SettingsPage({
  search,
  hash,
  onNavigate,
}: {
  search: SettingsSearchParams;
  hash: string;
  onNavigate: (
    next: SettingsSearchParams,
    options?: { replace?: boolean },
  ) => void;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('config:update');
  const { effective: locale } = useLocale();
  const editor = useConfigEditor();
  const history = useConfigHistory();
  const latest = editor.data;
  const draft = useSettingsDraft();
  const newer = Boolean(latest && draft && isBehind(draft, latest));
  // Until the newer version is loaded, the edits are compared with the file
  // they were made on; the other person's changes are not among them.
  const data = useMemo(
    () =>
      newer && latest && draft
        ? { ...latest, file_config: draft.file }
        : latest,
    [newer, latest, draft],
  );
  const localErrors = useRef(false);
  /** Where the keyboard goes once the review has closed. */
  const afterReview = useRef<{ path: string } | 'title' | null>(null);
  const save = useSettingsSave(latest, {
    hasLocalErrors: () => localErrors.current,
    onWritten: () => {
      afterReview.current = 'title';
    },
  });
  const restart = useRestartPending();

  const missing = draft === null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `missing` starts over after a reset.
  useEffect(() => {
    if (latest) adoptServerVersion(latest);
  }, [latest, missing]);

  // Without the server settings most of the page is gone, and so is its section
  // list; the few places left are links under the reason.
  const denied = !can('config:read') || isPermissionDenied(editor.error);
  const stillOpen = OTHER_PLACES.filter(({ id }) => mayOpenPlace(id, can));

  // ── Place ──
  // A setting says itself where it is now; older links name its old place.
  const requested: PlaceId | null =
    search.field &&
    (!isPlace(search.category) || isConfigPlace(search.category))
      ? (classifyConfigLeaf(search.field).categoryId as PlaceId)
      : isPlace(search.category)
        ? search.category
        : hash === 'workload-identities'
          ? 'credentials'
          : search.category
            ? 'network'
            : null;
  const place = requested ?? 'network';
  const [frameRef, frameWidth] = useElementWidth<HTMLDivElement>();
  // The width at which `@2xl` puts the list beside the settings.
  const besideList =
    frameWidth >=
    42 * Number.parseFloat(getComputedStyle(document.documentElement).fontSize);
  const placeLabel =
    [...CONFIG_PLACES, ...OTHER_PLACES].find((entry) => entry.id === place)
      ?.label ?? '';
  useShellTitle(null, requested ? placeLabel : undefined);

  // ── Draft, problems, changes ──
  const validation = useMemo(() => {
    if (!draft || !data) return null;
    if (draft.report) return draft.report;
    return data.last_validation?.revision === draft.revision &&
      !isLocallyEdited(draft)
      ? data.last_validation
      : null;
  }, [data, draft]);
  const reported = useMemo(() => reportIssues(validation), [validation]);
  const value = draft?.value;
  const replacements = draft?.replacements;
  const model = useMemo(
    () =>
      data && value && draft
        ? buildConfigEditorModel(
            {
              ...data,
              last_validation: validation,
              last_validated_revision: validation?.revision ?? null,
            },
            value,
          )
        : null,
    [data, draft, validation, value],
  );
  const changes = useMemo(
    () =>
      data && draft ? listChanges(data, draft.value, draft.replacements) : [],
    [data, draft],
  );
  const issues = useMemo((): ListedIssue[] => {
    if (!model || !data) return [];
    const local = model.leaves.flatMap((leaf): ListedIssue[] => {
      if (
        !leaf.modified ||
        !leaf.active ||
        leaf.unknown ||
        pathContains(ADMIN_PROVIDERS_PATH, leaf.pathString)
      )
        return [];
      const message = localError(
        leaf.pathString,
        scalarInfo(data.schema, leaf.schema),
        leaf.editorValue,
        locale,
      );
      return message
        ? [{ path: leaf.pathString, message, severity: 'error', code: 'local' }]
        : [];
    });
    const providers = changes.some(
      (change) => change.path === ADMIN_PROVIDERS_PATH,
    )
      ? providerErrors(data.schema, model.source).map(
          ({ path, message, missing }): ListedIssue => {
            const name = `Provider ${Number(/\d+/.exec(path)?.[0] ?? 0) + 1}`;
            return {
              path,
              message: missing
                ? `${name} needs a value`
                : `${name}: ${message}`,
              severity: 'error',
              code: 'local',
            };
          },
        )
      : [];
    const secrets = SECRET_PATHS.flatMap((path): ListedIssue[] => {
      const message = secretProblem(
        data,
        model.source as JsonObject,
        path,
        replacements?.[path] ?? null,
      );
      return message
        ? [{ path, message, severity: 'error', code: 'local' }]
        : [];
    });
    // Also inside lists, whose rows show no fields of their own.
    const hidden = hiddenUrlPaths(model.source)
      .map(configPathToString)
      .filter((path) => !local.some((issue) => issue.path === path))
      .map(
        (path): ListedIssue => ({
          path,
          message: 'Enter a value.',
          severity: 'error',
          code: 'local',
        }),
      );
    const own = [...local, ...hidden, ...secrets, ...providers];
    const named = new Set(own.map((issue) => issue.path));
    return [...own, ...reported.filter((issue) => !named.has(issue.path))];
  }, [changes, data, locale, model, replacements, reported]);
  const hasLocalErrors = issues.some((issue) => issue.code === 'local');
  useLayoutEffect(() => {
    localErrors.current = hasLocalErrors;
  }, [hasLocalErrors]);
  // Announcing a problem waits until the value is typed; saving does not.
  const [typing, setTypingPath] = useState<string | null>(null);
  const typingTimer = useRef<number | undefined>(undefined);
  const setTyping = useCallback((path: string | null) => {
    window.clearTimeout(typingTimer.current);
    setTypingPath(path);
    // A new sign-in provider is a small form: only leaving it finishes it.
    if (path !== null && !path.startsWith(ADMIN_PROVIDERS_PATH))
      typingTimer.current = window.setTimeout(() => setTypingPath(null), 700);
  }, []);
  useEffect(() => () => window.clearTimeout(typingTimer.current), []);
  const pressing = useRef(false);
  useEffect(() => {
    const press = () => {
      pressing.current = true;
    };
    const release = () => {
      pressing.current = false;
    };
    window.addEventListener('pointerdown', press, true);
    window.addEventListener('pointerup', release, true);
    window.addEventListener('pointercancel', release, true);
    document.addEventListener('focusin', rememberField);
    return () => {
      window.removeEventListener('pointerdown', press, true);
      window.removeEventListener('pointerup', release, true);
      window.removeEventListener('pointercancel', release, true);
      document.removeEventListener('focusin', rememberField);
    };
  }, []);
  const leaveField = useCallback(() => {
    if (!pressing.current) {
      setTyping(null);
      return;
    }
    // An error moves what is below it. It waits for the click that is under
    // way, or the button would slip from under the pointer.
    const settled = new AbortController();
    const settle = () => {
      settled.abort();
      window.setTimeout(() => setTyping(null));
    };
    window.addEventListener('pointerup', settle, { signal: settled.signal });
    window.addEventListener('pointercancel', settle, {
      signal: settled.signal,
    });
  }, [setTyping]);
  const shownErrors = issues.filter(
    (issue) =>
      issue.severity === 'error' &&
      !(typing !== null && pathContains(typing, issue.path)),
  );
  const pendingRestart = useMemo(
    () => (latest && model ? countAwaitingRestart(latest, model) : null),
    [latest, model],
  );
  const edited = draft !== null && isLocallyEdited(draft);
  useEffect(() => {
    if (!draft) return;
    updateSettingsMarker({
      // Someone else's draft is not this person's unsaved work.
      unsaved: canEdit ? changes.length : 0,
      onlyInThisTab: edited && changes.length > 0,
      pendingRestart,
    });
  }, [canEdit, changes.length, draft, edited, pendingRestart]);
  useEffect(() => {
    updateSettingsMarker({ pageOpen: true });
    return () => updateSettingsMarker({ pageOpen: false });
  }, []);

  // ── Rows ──
  const [openRows, setOpenRows] = useState<ReadonlySet<string>>(new Set());
  const [openGroups, setOpenGroups] = useState<Record<string, boolean>>({});
  const [conflicts, setConflicts] = useState<readonly string[]>([]);
  // They stand above the settings, usually outside the window.
  const conflictsRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (conflicts.length === 0) return;
    conflictsRef.current?.scrollIntoView({ block: 'center' });
    conflictsRef.current?.focus({ preventScroll: true });
  }, [conflicts]);
  const setOpen = useCallback((path: string, open: boolean) => {
    setOpenRows((current) => {
      if (current.has(path) === open) return current;
      const next = new Set(current);
      if (open) next.add(path);
      else next.delete(path);
      return next;
    });
  }, []);
  // However a row was opened, closing it leaves the keyboard on its button.
  const shownRows = useRef(openRows);
  useEffect(() => {
    const closed = [...shownRows.current].find((path) => !openRows.has(path));
    shownRows.current = openRows;
    if (closed && document.activeElement === document.body)
      document
        .querySelector<HTMLElement>(`[data-config-path="${closed}"] button`)
        ?.focus({ preventScroll: true });
  }, [openRows]);
  const groups = useMemo(
    () =>
      model && data && isConfigPlace(place)
        ? buildGroups(model, data.schema, place)
        : [],
    [data, model, place],
  );
  const context = useMemo(
    (): SettingsContextValue | null =>
      data && draft
        ? {
            data,
            value: draft.value,
            replacements: draft.replacements,
            generation: draft.generation,
            issues: reported,
            canEdit,
            isOpen: (path) => openRows.has(path),
            setOpen,
            typing,
            setTyping,
            leaveField,
            onChange: (next: JsonObject) => editSettings(next),
          }
        : null,
    [
      canEdit,
      data,
      draft,
      openRows,
      reported,
      setOpen,
      setTyping,
      leaveField,
      typing,
    ],
  );

  // The bar appears, grows, an error or "Undo change" is added: the row being
  // edited stays readable in full.
  const bar = useSaveBarRoom();
  const errorPaths = shownErrors.map((issue) => issue.path).join();
  // biome-ignore lint/correctness/useExhaustiveDependencies: each of them moves the row or the bar.
  useLayoutEffect(keepEditedRowInView, [
    bar.height,
    openRows,
    errorPaths,
    changes.length,
  ]);
  // A row that opens gets its focus only after that.
  // biome-ignore lint/correctness/useExhaustiveDependencies: each opened row counts.
  useEffect(keepEditedRowInView, [openRows]);

  // ── Jump to a setting ──
  const [target, setTarget] = useState<string | null>(search.field ?? null);
  useEffect(() => {
    if (search.field) setTarget(search.field);
  }, [search.field]);
  const prepared = useRef<string | null>(null);
  const [, requestReveal] = useState(0);
  useLayoutEffect(() => {
    if (!target || groups.length === 0) return;
    if (classifyConfigLeaf(target).categoryId !== place) return;
    if (prepared.current !== target) {
      prepared.current = target;
      const row = rowForPath(groups, target);
      if (!row) {
        prepared.current = null;
        setTarget(null);
        return;
      }
      const group = groups.find((entry) => entry.rows.includes(row));
      if (group?.quiet)
        setOpenGroups((current) => ({ ...current, [group.id]: true }));
      const provider = /^admin\.auth\.providers\[\d+\]/.exec(target)?.[0];
      setOpen(provider ?? row.path, true);
      // The row may be open already; focus it on the next render either way.
      requestReveal((count) => count + 1);
      return;
    }
    prepared.current = null;
    focusSetting(target);
    setTarget(null);
  });
  const reveal = (path: string) => {
    setTarget(path);
    onNavigate({
      category: classifyConfigLeaf(path).categoryId,
      field: path,
      q: search.q,
    });
  };

  // Without room for the list beside it, opening a place is a page change.
  const shownPlace = useRef(requested);
  useEffect(() => {
    if (shownPlace.current === requested) return;
    shownPlace.current = requested;
    if (search.field || (besideList && !denied)) return;
    document
      .getElementById(requested ? 'settings-place-title' : 'page-title')
      ?.focus();
  }, [besideList, denied, requested, search.field]);
  useEffect(() => {
    if (hash !== 'workload-identities' || place !== 'credentials') return;
    document
      .getElementById('workload-identities')
      ?.scrollIntoView({ block: 'start' });
  }, [hash, place]);

  const searchFor = useCallback(
    (query: string) => searchSettings(model, data?.schema ?? null, query),
    [data, model],
  );
  const behind = newer && save.stage === null;
  const errorPlaces = shownErrors
    .filter((issue) => issue.path)
    .map((issue) => classifyConfigLeaf(issue.path).categoryId);

  const notices =
    (isConfigPlace(place) || place === 'history') && !denied ? (
      <div
        className="flex flex-col gap-3 pb-6 empty:hidden"
        data-testid="config-status-zone"
      >
        {restart.pending ? (
          <Notice
            tone="warning"
            title={
              <span data-testid="restart-drift-banner">
                {restart.count
                  ? `Restart cc-lb to apply ${restart.count} ${restart.count === 1 ? 'change' : 'changes'}`
                  : 'Restart cc-lb to apply the saved settings'}
              </span>
            }
          >
            Saved <RelativeTime ts={new Date(restart.savedAtUnixSecs * 1000)} />
          </Notice>
        ) : null}
        {place !== 'history' &&
        history.isError &&
        !isPermissionDenied(history.error) ? (
          <Notice
            tone="warning"
            title="cc-lb may need a restart"
            action={
              <Button
                loading={history.isFetching}
                onClick={() => void history.refetch()}
              >
                Retry
              </Button>
            }
          >
            A due restart may be missing here.
          </Notice>
        ) : null}
        {data && editor.isError ? (
          <LoadFailure
            stale
            what="the settings"
            error={editor.error}
            retrying={editor.isFetching}
            onRetry={() => void editor.refetch()}
          />
        ) : null}
        {conflicts.length > 0 ? (
          <div
            ref={conflictsRef}
            tabIndex={-1}
            className="rounded-md outline-none focus-visible:outline-2 focus-visible:outline-accent"
          >
            <Notice
              tone="warning"
              title="Changed by you and by someone else"
              action={
                <Button
                  variant="ghost"
                  onClick={() => {
                    setConflicts([]);
                    focusTitle();
                  }}
                >
                  Dismiss
                </Button>
              }
            >
              <div className="flex flex-col gap-2">
                <span>Your values are kept. Check them before you save.</span>
                <IssueList
                  issues={conflicts.map((path) => ({
                    path,
                    message: 'changed on both sides',
                    severity: 'warning',
                  }))}
                  onOpen={reveal}
                />
              </div>
            </Notice>
          </div>
        ) : null}
        {reported.length > 0 && !save.reviewing ? (
          <Notice
            tone={
              reported.some((issue) => issue.severity === 'error')
                ? 'danger'
                : 'warning'
            }
            title="Result of the last check"
          >
            <div data-testid="config-validation-summary" className="pt-1">
              <IssueList issues={reported} onOpen={reveal} />
            </div>
          </Notice>
        ) : null}
      </div>
    ) : null;

  const content = () => {
    if (place === 'credentials') return <ProviderCredentials />;
    if (place === 'display') return <DisplaySettings />;
    if (place === 'history')
      return (
        <HistoryBackup
          data={data}
          latest={latest}
          draft={draft}
          changeCount={changes.length}
          validation={validation}
          save={save}
          configError={editor.error}
          retrying={editor.isFetching}
          onRetry={() => void editor.refetch()}
          onRestored={() => {
            save.clearProblem();
            setOpenRows(new Set());
            setConflicts([]);
          }}
        />
      );
    if (denied)
      return (
        <>
          <PermissionState />
          <nav aria-label="Settings you can open">
            <p className="text-body text-text-muted">You can still open:</p>
            <ul className="mt-1 flex flex-col items-start gap-x-5 sm:flex-row">
              {stillOpen.map(({ id, label }) => (
                <li key={id} className="flex min-h-6">
                  <Link
                    to="/settings"
                    search={{ category: id }}
                    className={SECTION_LINK_CLASS}
                  >
                    {label}
                  </Link>
                </li>
              ))}
            </ul>
          </nav>
        </>
      );
    if (!data && editor.isError)
      return (
        <>
          <PlaceHeading title={placeLabel} />
          <LoadFailure
            what="the settings"
            error={editor.error}
            retrying={editor.isFetching}
            onRetry={() => void editor.refetch()}
          />
        </>
      );
    if (!context) return <ConfigPlaceSkeleton title={placeLabel} />;
    return (
      <SettingsContext.Provider value={context}>
        <ConfigPlace
          key={place}
          title={placeLabel}
          groups={groups}
          changes={changes.filter((change) => change.place === place)}
          openGroups={openGroups}
          onToggleGroup={(id, open) =>
            setOpenGroups((current) => ({ ...current, [id]: open }))
          }
        />
      </SettingsContext.Provider>
    );
  };

  const writable = data?.file.mode !== 'read_only';
  return (
    <div ref={frameRef} className="@container" data-testid="settings">
      <div
        className={cx(
          'grid grid-cols-1',
          !denied &&
            'gap-x-8 @2xl:grid-cols-[11.875rem_minmax(0,1fr)] @4xl:gap-x-11',
        )}
      >
        {denied ? null : (
          <SettingsNav
            current={requested ?? (besideList ? place : null)}
            chosen={requested !== null}
            changes={changes}
            errorPlaces={errorPlaces}
            search={
              <SettingsSearch
                initialText={search.q ?? ''}
                search={searchFor}
                missing={
                  latest
                    ? null
                    : editor.isError
                      ? 'Could not load the settings'
                      : 'Loading the settings'
                }
                onClear={() => {
                  if (search.q)
                    onNavigate({ ...search, q: undefined }, { replace: true });
                }}
                onActivate={(result, query) => {
                  if (result.path) setTarget(result.path);
                  onNavigate({
                    category: result.place,
                    field: result.path,
                    q: query || undefined,
                  });
                }}
              />
            }
          />
        )}
        <div
          className={cx(
            'min-w-0 max-w-narrow @2xl:block',
            requested === null && !denied && 'hidden',
          )}
        >
          {denied && (requested === null || isConfigPlace(place)) ? null : (
            <Link
              to="/settings"
              search={{}}
              className={cx(
                '-ml-1 mb-2 inline-flex min-h-11 items-center gap-1.5 rounded-sm px-1 text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
                !denied && '@2xl:hidden',
              )}
            >
              <ArrowLeft
                aria-hidden="true"
                strokeWidth={1.75}
                className="size-4"
              />
              All settings
            </Link>
          )}
          {notices}
          {content()}
        </div>
      </div>
      {latest && draft ? (
        <SaveBar
          save={save}
          count={changes.length}
          ref={bar.ref}
          compact={bar.compact}
          errorCount={shownErrors.length}
          onShowError={() => {
            const first = shownErrors.find((issue) => issue.path);
            if (first) reveal(first.path);
            // A problem of the whole file is explained in the review.
            else save.showProblems();
          }}
          writable={writable}
          behind={behind}
          storedOnServer={draft.onServer && !edited}
          onLoadLatest={() => {
            save.clearProblem();
            // An open row would put back a value of the older version.
            setOpenRows(new Set());
            setConflicts(loadLatestKeepingEdits(latest));
          }}
          onGone={focusTitle}
          onDiscarded={() => {
            setOpenRows(new Set());
            setConflicts([]);
            // The bar that had the focus is gone.
            focusTitle();
          }}
        />
      ) : null}
      {data && draft ? (
        <ReviewDialog
          save={save}
          changes={changes}
          issues={issues}
          replacedPaths={SECRET_PATHS.filter(
            (path) => draft.replacements[path] !== null,
          )}
          file={data.file}
          writable={writable}
          valid={
            !hasLocalErrors &&
            (writable
              ? reportIsValid(validation)
              : validation?.file.valid === true)
          }
          problem={save.reviewing ? save.problem : null}
          onOpenSetting={(path) => {
            // The dialog holds the focus until it is gone.
            afterReview.current = { path };
            save.closeReview();
          }}
          finalFocus={() => {
            const next = afterReview.current;
            afterReview.current = null;
            if (next === null) {
              // Opened from the menu, the pressed item is gone.
              setTimeout(() => {
                if (document.activeElement !== document.body) return;
                document
                  .querySelector<HTMLElement>(
                    '[data-testid="settings-save-bar"] [aria-haspopup]',
                  )
                  ?.focus();
              });
              return true;
            }
            queueMicrotask(() => {
              if (next === 'title') focusTitle();
              else reveal(next.path);
            });
            return false;
          }}
        />
      ) : null}
      <span className="sr-only" role="status">
        {conflicts.length > 0
          ? `${conflicts.map(configSettingName).join(', ')} changed on both sides`
          : ''}
      </span>
    </div>
  );
}
