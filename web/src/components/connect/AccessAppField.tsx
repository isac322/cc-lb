import { type RefObject, useEffect, useState } from 'react';
import { TextField } from './SignInFields';
import type { ConnectSetup } from './useConnectSetup';

/**
 * The one thing the server cannot know about a Cloudflare Access sign-in, so
 * it is asked for before Copy. Shown only for that sign-in.
 */
export function AccessAppField({
  setup,
  fieldRef,
}: {
  setup: ConnectSetup;
  fieldRef: RefObject<HTMLDivElement | null>;
}) {
  const value = setup.cfAppUrl ?? '';
  // An empty field is a question, not a mistake, until it was filled once.
  const [filled, setFilled] = useState(value !== '');
  useEffect(() => {
    if (value) setFilled(true);
  }, [value]);
  return (
    <div ref={fieldRef} className="max-w-xl">
      <TextField
        label="Address of your Access application"
        type="url"
        placeholder="https://app.example.com"
        hint="In Cloudflare Zero Trust under Access controls > Applications, or ask your cc-lb admin."
        value={value}
        error={filled ? setup.errors.cfAppUrl : null}
        onChange={setup.setCfAppUrl}
      />
    </div>
  );
}
