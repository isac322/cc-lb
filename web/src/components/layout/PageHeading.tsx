import type { ComponentPropsWithRef } from 'react';
import { cx } from '../ui/primitives';

/**
 * The one h1 of a screen: the shell's top bar renders it, or a full-screen
 * state that replaces the shell. Pages only name themselves, through a frame.
 */
export function PageHeading({
  className,
  ...props
}: Omit<ComponentPropsWithRef<'h1'>, 'children'> & { children: string }) {
  return (
    <h1 className={cx('text-title-page text-text', className)} {...props} />
  );
}
