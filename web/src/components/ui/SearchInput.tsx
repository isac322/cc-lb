import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { Search, X } from 'lucide-react';
import {
  type ComponentPropsWithoutRef,
  type RefObject,
  useImperativeHandle,
  useRef,
} from 'react';
import { cx, INPUT_SM_CLASS } from './primitives';

/**
 * The one search field. Its own neutral X replaces the browser's, and Escape
 * clears it too unless `onKeyDown` already handled the key.
 */
export function SearchInput({
  ref,
  value,
  onValueChange,
  onKeyDown,
  className,
  ...rest
}: Omit<
  ComponentPropsWithoutRef<typeof Input>,
  'type' | 'value' | 'onChange' | 'onValueChange' | 'className'
> & {
  ref?: RefObject<HTMLInputElement | null>;
  value: string;
  onValueChange: (value: string) => void;
  /** Places the field; its look is fixed. */
  className?: string;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  useImperativeHandle(ref, () => inputRef.current as HTMLInputElement, []);
  return (
    <div className={cx('relative min-w-0', className)}>
      <Search
        aria-hidden="true"
        strokeWidth={1.75}
        className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-text-faint"
      />
      <Input
        {...rest}
        ref={inputRef}
        type="search"
        value={value}
        onValueChange={(next) => onValueChange(next)}
        onKeyDown={(event) => {
          onKeyDown?.(event);
          if (event.key === 'Escape' && value && !event.defaultPrevented) {
            event.preventDefault();
            onValueChange('');
          }
        }}
        className={cx(
          INPUT_SM_CLASS,
          'pl-8 [&::-webkit-search-cancel-button]:appearance-none',
          value ? 'pr-9 max-lg:pr-11' : 'pr-2',
        )}
      />
      {value ? (
        <SdkButton
          type="button"
          aria-label="Clear search"
          className="absolute top-1/2 right-0.5 flex size-8 -translate-y-1/2 items-center justify-center rounded-sm text-text-muted transition-colors hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent max-lg:right-0 max-lg:size-11"
          onClick={() => {
            inputRef.current?.focus();
            onValueChange('');
          }}
        >
          <X aria-hidden="true" className="size-4" strokeWidth={1.75} />
        </SdkButton>
      ) : null}
    </div>
  );
}
