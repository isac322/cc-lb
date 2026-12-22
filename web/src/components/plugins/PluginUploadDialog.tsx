import { Upload } from 'lucide-react';
import { useRef, useState } from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../lib/api';
import { usePluginRegistry, useUploadWasm } from '../../lib/queries';
import { FileInput } from '../ui/NativeControls';
import { Button, cx, Modal, Notice, Spinner } from '../ui/primitives';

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

function VersionRow({
  label,
  version,
  sha256,
}: {
  label: string;
  version: string | null | undefined;
  sha256: string;
}) {
  return (
    <div className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-4 border-b border-row py-2.5">
      <dt className="text-text-muted">{label}</dt>
      <dd className="min-w-0 text-text">
        {version ? `Version ${version}` : 'No version'}
        <code className="ml-2 font-mono text-data text-text-faint">
          {sha256.slice(0, 12)}
        </code>
      </dd>
    </div>
  );
}

/**
 * Adds a `.wasm` plugin. A file with the name of a plugin that is already in
 * the library asks in the same dialog before it replaces that plugin.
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
  const [dragging, setDragging] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [replacement, setReplacement] = useState<{
    file: File;
    body: ReplacementConfirmationBody;
  } | null>(null);
  const uploading = upload.isPending;
  const uses =
    registry.data?.entries.find(
      (plugin) => plugin.id === replacement?.body.replace_registry_id,
    )?.refcount ?? 0;

  const reset = () => {
    setError(null);
    setReplacement(null);
    setDragging(false);
  };

  const send = (file: File, confirmed?: ReplacementConfirmationBody) => {
    if (uploading) return;
    setError(null);
    upload.mutate(
      confirmed
        ? {
            file,
            confirmReplacement: true,
            replaceRegistryId: confirmed.replace_registry_id,
            expectedRevision: confirmed.expected_revision,
          }
        : { file },
      {
        onSuccess: (saved) => {
          toast.success(
            confirmed
              ? `Replaced ${confirmed.name}`
              : saved.idempotent
                ? `${saved.original_filename} is already in the library`
                : `Uploaded ${saved.original_filename}`,
          );
          reset();
          onUploaded(saved.id);
        },
        onError: (cause) => {
          if (
            cause instanceof ApiError &&
            isReplacementConfirmationBody(cause.body)
          ) {
            setReplacement({ file, body: cause.body });
            return;
          }
          setError(cause instanceof Error ? cause.message : String(cause));
        },
      },
    );
  };

  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!next) reset();
        onOpenChange(next);
      }}
      preventDismiss={uploading}
      size="md"
      title={
        replacement ? `Replace ${replacement.body.name}?` : 'Upload plugin'
      }
      description={
        replacement
          ? undefined
          : 'Uploading changes nothing yet. You add the plugin to principals afterwards.'
      }
      footer={
        replacement ? (
          <>
            <Button disabled={uploading} onClick={() => setReplacement(null)}>
              Back
            </Button>
            <Button
              variant="primary"
              loading={uploading}
              onClick={() => send(replacement.file, replacement.body)}
            >
              Replace {replacement.body.name}
            </Button>
          </>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-4">
        {replacement ? (
          <>
            <p className="text-body text-text">
              {uses > 0
                ? `It is used in ${uses} ${uses === 1 ? 'place' : 'places'}. New requests there run the new file as soon as you replace it.`
                : 'A plugin with this name is already in the library. Nothing uses it yet.'}
            </p>
            <dl className="border-t border-row text-body">
              <VersionRow
                label="In use now"
                version={replacement.body.current_version}
                sha256={replacement.body.current_sha256_hex}
              />
              <VersionRow
                label="Your file"
                version={replacement.body.incoming_version}
                sha256={replacement.body.incoming_sha256_hex}
              />
            </dl>
          </>
        ) : (
          <>
            <button
              type="button"
              aria-label={uploading ? 'Uploading plugin' : 'Choose .wasm file'}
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
              onDragOver={(event) => {
                event.preventDefault();
                setDragging(true);
              }}
              onDragLeave={() => setDragging(false)}
              onDrop={(event) => {
                event.preventDefault();
                setDragging(false);
                const file = event.dataTransfer.files[0];
                if (file) send(file);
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
              <span>
                <span className="block text-body font-medium text-text">
                  {uploading ? 'Uploading and checking' : 'Choose .wasm file'}
                </span>
                <span className="mt-0.5 block text-body-sm text-text-muted">
                  <span className="max-sm:hidden">Or drop it here. </span>
                  Up to 32 MiB.
                </span>
              </span>
            </button>
            <FileInput
              ref={fileRef}
              aria-label="Plugin file"
              accept=".wasm"
              className="hidden"
              disabled={uploading}
              onFile={(file) => {
                if (file) send(file);
              }}
            />
          </>
        )}
        {error ? (
          <Notice tone="danger" title="The plugin was not uploaded">
            {error}
          </Notice>
        ) : null}
      </div>
    </Modal>
  );
}
