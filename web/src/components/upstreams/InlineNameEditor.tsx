import { Input } from '@ui-sdk/react/input';
import { Pencil } from 'lucide-react';
import { type KeyboardEvent, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../lib/authSession';
import { type Upstream, useUpdateUpstream } from '../../lib/queries';
import { cx, Spinner } from '../ui/primitives';

type Props = {
  upstream: Upstream;
  className?: string;
};

export function InlineNameEditor({ upstream, className }: Props) {
  const canEdit = useOrdinaryPermission()('upstreams:update');
  const [isEditing, setIsEditing] = useState(false);
  const [name, setName] = useState(upstream.name);
  const inputRef = useRef<HTMLInputElement>(null);
  const saveStartedRef = useRef(false);
  const updateUpstream = useUpdateUpstream();

  useEffect(() => {
    if (isEditing && inputRef.current) {
      inputRef.current.focus();
    }
  }, [isEditing]);

  useEffect(() => {
    if (!isEditing) {
      setName(upstream.name);
    }
  }, [upstream.name, isEditing]);

  const handleSave = () => {
    if (saveStartedRef.current) return;

    const trimmedNewName = name.trim();
    saveStartedRef.current = true;

    if (!trimmedNewName || trimmedNewName === upstream.name) {
      setIsEditing(false);
      setName(upstream.name);
      return;
    }

    updateUpstream.mutate(
      {
        id: upstream.id,
        body: { name: trimmedNewName },
        spec_revision: upstream.spec_revision,
      },
      {
        onSuccess: () => {
          toast.success('Name updated');
          setIsEditing(false);
        },
        onError: () => {
          setName(upstream.name);
          setIsEditing(false);
        },
      },
    );
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      handleSave();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      saveStartedRef.current = true;
      setName(upstream.name);
      setIsEditing(false);
    }
  };

  if (!canEdit) return <span className={className}>{upstream.name}</span>;

  if (isEditing) {
    // The control must keep reading as the title, not as a boxed form field:
    // same title-page type and line box, auto-sized to the current text by an
    // invisible sizer so typing never shifts the layout, and the same dotted
    // underline the resting title hints at on hover.
    return (
      <span className={cx('relative inline-grid max-w-full', className)}>
        <span
          aria-hidden="true"
          className="invisible col-start-1 row-start-1 block min-w-0 overflow-hidden whitespace-pre text-title-page"
        >
          {name.length > 0 ? name : ' '}
        </span>
        <Input
          className={cx(
            'col-start-1 row-start-1 w-full min-w-0 rounded-sm border-b border-dotted border-text-faint bg-transparent text-title-page text-text transition-colors',
            'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
            updateUpstream.isPending && 'cursor-not-allowed opacity-50',
          )}
          disabled={updateUpstream.isPending}
          onBlur={handleSave}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={handleKeyDown}
          ref={inputRef}
          type="text"
          aria-label="Upstream name"
          value={name}
        />
        {updateUpstream.isPending && (
          <Spinner className="absolute right-0 top-1/2 size-4 -translate-y-1/2 text-text-faint" />
        )}
      </span>
    );
  }

  return (
    <button
      type="button"
      title="Rename"
      className={cx(
        'group/name inline-flex max-w-full items-baseline gap-2 rounded-sm text-left text-title-page text-text wrap-anywhere focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11 max-lg:items-center',
        className,
      )}
      onClick={() => {
        saveStartedRef.current = false;
        setName(upstream.name);
        setIsEditing(true);
      }}
    >
      {upstream.name}
      <Pencil
        aria-hidden="true"
        strokeWidth={1.75}
        className="size-4 shrink-0 self-center text-text-faint group-hover/name:text-text"
      />
    </button>
  );
}
