import { useLocation, useNavigate } from '@tanstack/react-router';
import { type KeyboardEvent, useEffect, useRef, useState } from 'react';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  usePrincipalWritePending,
  useUpstreams,
} from '../../../lib/queries';
import { PRINCIPAL_LIMITS_ANCHOR } from '../../../lib/requestErrorCodes';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { ValueRow } from '../../kit/ValueRow';
import { HelpIcon } from '../../ui/HelpIcon';
import { CapsEditor, ModelsEditor, UpstreamsEditor } from './AccessEditors';
import { CAP_RULE, capSentence } from './model';
import { NameList, UpstreamNames, upstreamCondition } from './NameList';

type Editing = 'models' | 'upstreams' | 'caps' | null;

const EDIT_LABEL: Record<Exclude<Editing, null>, string> = {
  models: 'Edit the models it can use',
  upstreams: 'Edit the upstreams it runs on',
  caps: 'Edit caps',
};

/** What the principal may use: models, upstreams and caps. */
export function PolicyTab({
  principal,
  usedBy,
}: {
  principal: Principal;
  /** Whose use is summed: "all keys together"; undefined for just one. */
  usedBy: string | undefined;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('principals:update');
  const numbers = useNumbers();
  const inventory = useUpstreams();
  const { byId: states } = useUpstreamStates();
  const hash = useLocation({ select: (location) => location.hash }).replace(
    /^#/,
    '',
  );
  const navigate = useNavigate();
  const [editing, setEditing] = useState<Editing>(null);
  const [dirty, setDirty] = useState(false);
  const writing = usePrincipalWritePending(principal.id) > 0;
  const rowsRef = useRef<HTMLDivElement>(null);
  // `ValueRow` returns focus to Edit only if Edit opened it. A link may have.
  const last = useRef<Editing>(null);
  useEffect(() => {
    const closed = last.current;
    last.current = editing;
    if (editing || !closed || document.activeElement !== document.body) return;
    rowsRef.current
      ?.querySelector<HTMLElement>(`[aria-label="${EDIT_LABEL[closed]}"]`)
      ?.focus({ preventScroll: true });
  }, [editing]);
  const guard = useDirtyGuard({
    dirty,
    onDiscard: () => setEditing(null),
    searchKeys: ['selectedId', 'view'],
  });

  // Arriving from a refused request: open the row that can fix it.
  useEffect(() => {
    if (hash === PRINCIPAL_LIMITS_ANCHOR && canEdit) {
      setEditing('caps');
      // The address is used up, so the same link works again.
      void navigate({
        to: '.',
        search: true,
        hash: '',
        replace: true,
        resetScroll: false,
      });
    }
  }, [hash, canEdit, navigate]);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const { target } = event;
    if (
      event.key !== 'Escape' ||
      event.defaultPrevented ||
      !editing ||
      writing ||
      !(target instanceof Element) ||
      // Menus and dialogs of the editor close on their own.
      !event.currentTarget.contains(target) ||
      target.getAttribute('aria-expanded') === 'true'
    ) {
      return;
    }
    event.preventDefault();
    guard.guardClose(() => setEditing(null));
  };
  const edit = (next: Exclude<Editing, null>) =>
    canEdit ? () => guard.guardClose(() => setEditing(next)) : undefined;
  const editor = {
    principal,
    onDirty: setDirty,
    onCancel: () => setEditing(null),
    onSaved: () => setEditing(null),
  };

  const upstreams = principal.allowed_upstreams.map((id) => {
    const upstream = inventory.data?.upstreams.find((item) => item.id === id);
    return {
      id,
      name:
        upstream?.name ??
        (inventory.data === undefined ? id : `Removed upstream ${id}`),
      condition: upstreamCondition(states.get(id)),
    };
  });
  return (
    <>
      <div className="@container flex min-w-0 flex-col gap-3">
        {canEdit ? null : (
          <p className="text-body-sm text-text-muted">
            Your role can only view this
          </p>
        )}
        <div
          ref={rowsRef}
          className={canEdit ? '-mt-3' : undefined}
          onKeyDown={onKeyDown}
        >
          <ValueRow
            label="Models"
            value={
              principal.allowed_models.length === 0 ? (
                'Any model'
              ) : (
                <NameList names={principal.allowed_models} />
              )
            }
            editLabel={EDIT_LABEL.models}
            onEdit={edit('models')}
            editor={
              editing === 'models' ? <ModelsEditor {...editor} /> : undefined
            }
          />
          <ValueRow
            label="Upstreams"
            value={
              upstreams.length === 0 ? (
                'All upstreams'
              ) : (
                <UpstreamNames items={upstreams} />
              )
            }
            editLabel={EDIT_LABEL.upstreams}
            onEdit={edit('upstreams')}
            editor={
              editing === 'upstreams' ? (
                <UpstreamsEditor {...editor} />
              ) : undefined
            }
          />
          <ValueRow
            id={PRINCIPAL_LIMITS_ANCHOR}
            label={
              principal.default_limits.length > 0 && editing !== 'caps' ? (
                <span className="inline-flex items-center gap-1.5">
                  Caps
                  <HelpIcon label="How caps are counted" text={CAP_RULE} />
                </span>
              ) : (
                'Caps'
              )
            }
            value={
              principal.default_limits.length === 0 ? (
                'None'
              ) : (
                <ul className="flex flex-col gap-0.5">
                  {principal.default_limits.map((cap, index) => (
                    <li key={index}>{capSentence(cap, numbers)}</li>
                  ))}
                </ul>
              )
            }
            editLabel={EDIT_LABEL.caps}
            onEdit={edit('caps')}
            editor={
              editing === 'caps' ? (
                <CapsEditor {...editor} usedBy={usedBy} />
              ) : undefined
            }
          />
        </div>
      </div>
      <DirtyGuardDialog guard={guard} subject={principal.name} />
    </>
  );
}
