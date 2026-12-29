import { Upload } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { ApiError, isPermissionDenied } from '../../lib/api';
import { serverSentence } from '../../lib/errors';
import {
  type PluginEntry,
  usePluginRegistry,
  useUploadWasm,
} from '../../lib/queries';
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { FileInput } from '../ui/NativeControls';
import { Button, cx, Modal, Notice, Spinner } from '../ui/primitives';
import { readWasmFile, type WasmFileInfo } from './wasmFile';

interface ReplacementConfirmationBody {
  error: 'replacement_confirmation_required';
  name: string;
  replace_registry_id: string;
  expected_revision: number;
  current_version?: string | null;
  incoming_version?: string | null;
  current_sha256_hex: string;
  incoming_sha256_hex: string;
}

function isReplacementConfirmationBody(
  body: unknown,
): body is ReplacementConfirmationBody {
  if (!body || typeof body !== 'object') return false;
  const record = body as Record<string, unknown>;
  return (
    record.error === 'replacement_confirmation_required' &&
    typeof record.name === 'string' &&
    typeof record.replace_registry_id === 'string' &&
    typeof record.expected_revision === 'number' &&
    typeof record.current_sha256_hex === 'string' &&
    typeof record.incoming_sha256_hex === 'string'
  );
}

/** The plugin a file would replace, as it was when the user was asked. */
interface Replacement {
  file: File;
  id: string;
  name: string;
  revision: number;
  current: { version?: string | null; sha256: string };
  incoming: { version?: string | null; sha256?: string };
}

function replacementOf(
  file: File,
  info: WasmFileInfo,
  entry: PluginEntry,
): Replacement {
  return {
    file,
    id: entry.id,
    name: entry.name,
    revision: entry.revision,
    current: { version: entry.version, sha256: entry.sha256_hex },
    incoming: { version: info.version },
  };
}

function VersionRow({
  label,
  version,
  sha256,
}: {
  label: string;
  version?: string | null;
  sha256?: string;
}) {
  return (
    <div className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-4 border-b border-row py-2.5">
      <dt className="text-text-muted">{label}</dt>
      <dd className="min-w-0 text-text">
        {version ? `Version ${version}` : 'No version'}
        {sha256 ? (
          <code className="ml-2 font-mono text-data text-text-faint">
            {sha256.slice(0, 12)}
          </code>
        ) : null}
      </dd>
    </div>
  );
}

/**
 * Adds a `.wasm` plugin. A file with the name of a plugin that is in use asks
 * in the same dialog before it replaces that plugin. The server asks only when
 * the version is not newer, so the page reads the name from the file itself.
 */
export function PluginUploadDialog({
  open,
  onOpenChange,
  onUploaded,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onUploaded: (id: string) => void;
}) {
  const upload = useUploadWasm();
  const registry = usePluginRegistry();
  const fileRef = useRef<HTMLInputElement>(null);
  const chooseRef = useRef<HTMLButtonElement>(null);
  const backRef = useRef<HTMLButtonElement>(null);
  const [dragging, setDragging] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [replacement, setReplacement] = useState<Replacement | null>(null);
  const [uploading, setUploading] = useState(false);
  const running = useRef(false);
  const uses =
    registry.data?.entries.find((plugin) => plugin.id === replacement?.id)
      ?.refcount ?? 0;

  const reset = () => {
    setError(null);
    setReplacement(null);
    setDragging(false);
  };
  const close = () => {
    reset();
    onOpenChange(false);
  };

  const leaveQuestion = () => {
    setError(null);
    setReplacement(null);
  };
  // Back, Escape and a press outside go one step back; Close leaves.
  const requestClose = (reason?: string) => {
    if (uploading) return;
    if (replacement && reason !== 'close-press') leaveQuestion();
    else close();
  };
  useOverlayHistory(open, requestClose);

  const library = async (): Promise<readonly PluginEntry[]> => {
    const { data, error: failure } = await registry.refetch();
    // Who may upload but not read learns of a replacement only afterwards.
    if (isPermissionDenied(failure)) return [];
    if (failure || !data) throw new Error('The library could not be checked.');
    return data.entries;
  };

  const run = async (file: File, confirmed: Replacement | null) => {
    const info = readWasmFile(new Uint8Array(await file.arrayBuffer()));
    if (!info) {
      setError('This is not a WebAssembly file.');
      return;
    }
    if (!confirmed && info.name) {
      const entry = (await library()).find(({ name }) => name === info.name);
      // With equal versions the server knows whether the file is the same.
      if (entry?.refcount && entry.version !== info.version) {
        setReplacement(replacementOf(file, info, entry));
        return;
      }
    }
    try {
      const saved = await upload.mutateAsync(
        confirmed
          ? {
              file,
              confirmReplacement: true,
              replaceRegistryId: confirmed.id,
              expectedRevision: confirmed.revision,
            }
          : { file },
      );
      toast.success(
        saved.action === 'replaced'
          ? `${confirmed?.name ?? info.name ?? saved.original_filename} replaced`
          : saved.idempotent
            ? `${saved.original_filename} is already in the library`
            : `${saved.original_filename} uploaded`,
      );
      reset();
      onUploaded(saved.id);
    } catch (cause) {
      if (
        cause instanceof ApiError &&
        isReplacementConfirmationBody(cause.body)
      ) {
        const { body } = cause;
        setReplacement({
          file,
          id: body.replace_registry_id,
          name: body.name,
          revision: body.expected_revision,
          current: {
            version: body.current_version,
            sha256: body.current_sha256_hex,
          },
          incoming: {
            version: body.incoming_version,
            sha256: body.incoming_sha256_hex,
          },
        });
        return;
      }
      if (
        confirmed &&
        cause instanceof ApiError &&
        cause.code === 'replacement_confirmation_mismatch'
      ) {
        const entry = (await library()).find(({ id }) => id === confirmed.id);
        setReplacement(entry ? replacementOf(file, info, entry) : null);
        setError('It was changed elsewhere meanwhile. Try again.');
        return;
      }
      throw cause;
    }
  };

  const send = async (file: File, confirmed: Replacement | null = null) => {
    if (running.current) return;
    running.current = true;
    setUploading(true);
    setError(null);
    try {
      await run(file, confirmed);
    } catch (cause) {
      setError(serverSentence(cause) ?? 'cc-lb did not accept the file.');
    } finally {
      running.current = false;
      setUploading(false);
    }
  };

  // The control that was pressed goes away with its step.
  const asked = replacement !== null;
  const wasAsked = useRef(asked);
  useEffect(() => {
    if (wasAsked.current === asked) return;
    wasAsked.current = asked;
    (asked ? backRef : chooseRef).current?.focus();
  }, [asked]);

  // The whole window takes the file: beside the dialog the browser would open
  // it as a page.
  const onDropped = useRef<(file: File) => void>(() => {});
  onDropped.current = (file) => {
    if (!asked) void send(file);
  };
  useEffect(() => {
    if (!open) return;
    const over = (event: DragEvent) => {
      event.preventDefault();
      setDragging(true);
    };
    const leave = (event: DragEvent) => {
      if (event.relatedTarget === null) setDragging(false);
    };
    const drop = (event: DragEvent) => {
      event.preventDefault();
      setDragging(false);
      const file = event.dataTransfer?.files[0];
      if (file) onDropped.current(file);
    };
    window.addEventListener('dragover', over);
    window.addEventListener('dragleave', leave);
    window.addEventListener('drop', drop);
    return () => {
      window.removeEventListener('dragover', over);
      window.removeEventListener('dragleave', leave);
      window.removeEventListener('drop', drop);
    };
  }, [open]);

  return (
    <Modal
      open={open}
      onOpenChange={(next, { reason }) => {
        if (next) onOpenChange(true);
        else requestClose(reason);
      }}
      preventDismiss={uploading}
      size="md"
      title={replacement ? `Replace ${replacement.name}?` : 'Upload plugin'}
      description={
        replacement ? undefined : 'Nothing uses it until you add it.'
      }
      footer={
        replacement ? (
          <>
            <Button ref={backRef} disabled={uploading} onClick={leaveQuestion}>
              Back
            </Button>
            <Button
              variant="primary"
              loading={uploading}
              onClick={() => void send(replacement.file, replacement)}
            >
              Replace {replacement.name}
            </Button>
          </>
        ) : (
          <Button disabled={uploading} onClick={close}>
            Cancel
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-4">
        {replacement ? (
          <>
            <p className="text-body text-text">
              {uses > 0
                ? `It is in use ${uses === 1 ? 'once' : `${uses} times`}. New requests run the new file as soon as you replace it.`
                : 'The name is taken. Nothing uses it yet.'}
            </p>
            <dl className="border-t border-row text-body">
              <VersionRow label="In use now" {...replacement.current} />
              <VersionRow label="Your file" {...replacement.incoming} />
            </dl>
          </>
        ) : (
          <>
            <button
              ref={chooseRef}
              type="button"
              aria-disabled={uploading || undefined}
              aria-busy={uploading || undefined}
              className={cx(
                'flex w-full items-center gap-3 rounded-md border border-dashed px-4 py-4 text-left sm:flex-col sm:gap-2 sm:py-10 sm:text-center',
                'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
                dragging ? 'border-text bg-raise' : 'border-subtle-strong',
                uploading ? 'cursor-progress' : 'hover:bg-hover-bg',
              )}
              onClick={() => {
                if (!uploading) fileRef.current?.click();
              }}
            >
              {uploading ? (
                <Spinner className="size-5" />
              ) : (
                <Upload
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className="size-5 shrink-0 text-text-muted"
                />
              )}
              <span className="text-body font-medium text-text">
                {uploading
                  ? 'Uploading and checking'
                  : 'Choose or drop a .wasm file'}
              </span>
            </button>
            <FileInput
              ref={fileRef}
              aria-label="Plugin file"
              accept=".wasm"
              className="hidden"
              disabled={uploading}
              onFile={(file) => {
                if (file) void send(file);
              }}
            />
          </>
        )}
        {error ? (
          <Notice
            tone="danger"
            title={
              replacement
                ? 'The plugin was not replaced'
                : 'The plugin was not uploaded'
            }
          >
            {error}
          </Notice>
        ) : null}
      </div>
    </Modal>
  );
}
