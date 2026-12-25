import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ChevronRight } from 'lucide-react';
import { useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import { type Principal, useCreatePrincipal } from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
import { DefaultPluginChainsSummary } from '../../plugins/DefaultPluginChainsEditor';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Modal,
  Notice,
  SECTION_LINK_CLASS,
} from '../../ui/primitives';
import {
  type CapDraft,
  capsReady,
  filledCaps,
  focusCapProblem,
  LimitsEditor,
} from '../LimitsEditor';
import { useZeroCapConfirm } from '../ZeroCapConfirm';
import { saveErrorText } from './accessMutations';
import { capSentence, KIND_LABEL } from './model';

const KINDS: readonly { value: Principal['kind']; hint?: string }[] = [
  { value: 'human' },
  { value: 'machine' },
  { value: 'admin', hint: 'no access to this console' },
];

export function CreatePrincipalDialog({
  open,
  onClose,
  onCreated,
}: {
  open: boolean;
  onClose: () => void;
  onCreated: (created: Principal) => void;
}) {
  const numbers = useNumbers();
  const create = useCreatePrincipal();
  // `isPending` is published a render late; a second click must not create two.
  const inFlight = useRef(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const kindName = useId();
  const [name, setName] = useState('');
  const [kind, setKind] = useState<Principal['kind']>('human');
  const [caps, setCaps] = useState<CapDraft[]>([]);
  const [showBlank, setShowBlank] = useState(false);
  const capsRef = useRef<HTMLDivElement>(null);
  const zeroCaps = useZeroCapConfirm();
  const filled = filledCaps(caps);
  const [showCaps, setShowCaps] = useState(false);
  const [missing, setMissing] = useState(false);
  const saving = create.isPending;
  const taken = create.error instanceof ApiError && create.error.status === 409;

  const close = () => {
    setName('');
    setKind('human');
    setCaps([]);
    setShowBlank(false);
    setShowCaps(false);
    setMissing(false);
    create.reset();
    onClose();
  };
  const guard = useDirtyGuard({
    dirty:
      open &&
      (name.trim() !== '' || caps.some((cap) => cap.cap_micros !== null)),
    onDiscard: close,
  });
  useOverlayHistory(open, () => {
    if (!saving) guard.guardClose(close);
  });
  const submit = async () => {
    if (inFlight.current) return;
    if (!name.trim()) {
      setMissing(true);
      nameRef.current?.focus();
      return;
    }
    if (!capsReady(caps)) {
      setShowBlank(true);
      setShowCaps(true);
      requestAnimationFrame(() => focusCapProblem(capsRef.current));
      return;
    }
    if (!(await zeroCaps.confirm(name.trim(), filled))) return;
    // Two presses may both have waited for the answer.
    if (inFlight.current) return;
    inFlight.current = true;
    create.mutate(
      { name: name.trim(), kind, default_limits: filled },
      {
        onSuccess: (created) => {
          toast.success(`${created.name} added`);
          guard.release();
          close();
          onCreated(created);
        },
        onError: (error) => {
          if (!(error instanceof ApiError && error.status === 409)) return;
          // The field is locked until the failure is on screen.
          requestAnimationFrame(() => nameRef.current?.focus());
        },
        onSettled: () => {
          inFlight.current = false;
        },
      },
    );
  };

  return (
    <>
      <Modal
        open={open}
        preventDismiss={saving}
        onOpenChange={(next) => {
          if (!next) guard.guardClose(close);
        }}
        title="Add principal"
        footer={
          <>
            <Button disabled={saving} onClick={close}>
              Cancel
            </Button>
            <Button
              variant="primary"
              loading={saving}
              onClick={() => void submit()}
            >
              {saving ? 'Adding...' : 'Add principal'}
            </Button>
          </>
        }
      >
        <form
          noValidate
          className="flex flex-col gap-6"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          <Field
            label="Name"
            required
            error={
              missing
                ? 'Enter a name.'
                : taken
                  ? saveErrorText(create.error)
                  : undefined
            }
            hint="Cannot be changed later."
          >
            <Input
              ref={nameRef}
              className={INPUT_CLASS}
              value={name}
              placeholder="ada.park or ci-code-review"
              autoComplete="off"
              disabled={saving}
              onBlur={() => {
                if (name !== '' && !name.trim()) setMissing(true);
              }}
              onChange={(event) => {
                setName(event.target.value);
                setMissing(false);
                if (create.isError) create.reset();
              }}
            />
          </Field>
          <fieldset disabled={saving} className="flex min-w-0 flex-col">
            <legend className="mb-1 text-label text-text-muted">Kind</legend>
            {KINDS.map((option) => (
              <label
                key={option.value}
                className="flex min-h-11 cursor-pointer items-start gap-2.5 py-1.5 lg:min-h-8"
              >
                <input
                  type="radio"
                  name={kindName}
                  className="mt-0.5 size-4 shrink-0 cursor-pointer accent-accent"
                  checked={kind === option.value}
                  onChange={() => setKind(option.value)}
                />
                <span className="flex min-w-0 flex-wrap gap-x-2 text-body text-text">
                  <span className="font-medium">
                    {KIND_LABEL[option.value]}
                  </span>
                  {option.hint ? (
                    <span className="text-text-faint">{option.hint}</span>
                  ) : null}
                </span>
              </label>
            ))}
          </fieldset>
          <div className="flex flex-col">
            <button
              type="button"
              aria-expanded={showCaps}
              onClick={() => setShowCaps((shown) => !shown)}
              className="flex min-h-11 items-center gap-2 rounded-xs border-t border-subtle text-left text-body focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              <ChevronRight
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'size-4 shrink-0 text-text-faint transition-transform motion-reduce:transition-none',
                  showCaps && 'rotate-90',
                )}
              />
              <span className="font-medium text-text">Caps</span>
              <span className="min-w-0 text-text-faint">
                {filled.length === 0
                  ? 'none, optional'
                  : filled.map((cap) => capSentence(cap, numbers)).join('; ')}
              </span>
            </button>
            {showCaps ? (
              <div ref={capsRef} className="pt-1 pb-4 pl-6">
                <LimitsEditor
                  value={caps}
                  onChange={(next) => {
                    setShowBlank(false);
                    setCaps(next);
                  }}
                  disabled={saving}
                  showBlank={showBlank}
                />
                {caps.some((cap) => cap.cap_micros === 0) ? (
                  <Notice tone="warning" className="mt-4">
                    A cap of 0 refuses every request it applies to.
                  </Notice>
                ) : null}
              </div>
            ) : null}
            <div className="border-y border-subtle py-3">
              <DefaultPluginChainsSummary
                editAction={
                  <Link
                    to="/plugins"
                    search={{
                      plugin: undefined,
                      action: undefined,
                      tab: 'defaults',
                    }}
                    className={SECTION_LINK_CLASS}
                  >
                    Edit defaults
                  </Link>
                }
              />
            </div>
          </div>
          {create.error && !taken ? (
            <Notice tone="danger" title="Not added">
              {saveErrorText(create.error)}
            </Notice>
          ) : null}
        </form>
      </Modal>
      <DirtyGuardDialog guard={guard} />
      {zeroCaps.dialog}
    </>
  );
}
