import { checkbox } from '@ui-sdk/core/checkbox';
import { fileInput } from '@ui-sdk/core/file-input';
import { usePart, usePrimitive } from '@ui-sdk/react/primitive';
import { type ComponentPropsWithRef, useLayoutEffect, useRef } from 'react';

type InputProps = Omit<ComponentPropsWithRef<'input'>, 'type'>;

// Keep a single native form control, including the browser's mixed state.
export function CheckboxInput({
  checked,
  indeterminate = false,
  onChange,
  ...props
}: Omit<InputProps, 'ref' | 'defaultChecked'> & {
  checked: boolean;
  indeterminate?: boolean;
}) {
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    if (input.current) input.current.indeterminate = indeterminate;
  }, [indeterminate]);
  const control = usePrimitive(checkbox, {
    checked: indeterminate ? 'indeterminate' : checked,
    disabled: props.disabled,
    required: props.required,
    readOnly: props.readOnly,
    onCheckedChange(next, details) {
      if (details.reason !== 'imperative') return;
      const node = input.current;
      if (!node || node.matches(':disabled') || next === 'indeterminate') {
        details.cancel();
      } else if (node.checked !== next) {
        node.click();
      }
    },
  });
  return usePart(
    control,
    'root',
    {},
    {
      ref: input,
      render: ({ ref: bind }) => (
        <input
          {...props}
          type="checkbox"
          checked={checked}
          ref={bind}
          onChange={(event) => {
            control.api.setChecked(event.currentTarget.checked, {
              reason: 'press',
              event: event.nativeEvent,
            });
            onChange?.(event);
          }}
        />
      ),
    },
    'input',
  );
}

// The SDK clears an unnamed picker before React's change event. Deliver the
// selected file from the SDK, including when the same file is chosen again.
const emptyFiles: File[] = [];
export function FileInput({
  onFile,
  ref,
  name,
  ...props
}: Omit<InputProps, 'onChange'> & {
  onFile: (selected: File) => void;
}) {
  const control = usePrimitive(fileInput, {
    disabled: props.disabled,
    // A picker that uploads immediately must forget the previous File even
    // when the user retries with the exact same object.
    value: name ? undefined : emptyFiles,
    name,
    required: props.required,
    onValueChange(files, details) {
      if (details.reason !== 'reset' && files[0]) onFile(files[0]);
    },
  });
  return usePart(
    control,
    'input',
    {},
    {
      ref,
      render: ({ ref: bind }) => <input {...props} ref={bind} type="file" />,
    },
    'input',
  );
}
