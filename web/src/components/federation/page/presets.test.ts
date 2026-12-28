import { expect, test } from 'vitest';
import {
  IDP_PRESETS,
  type IdpPresetDefaults,
  parseAndValidateMatchClaims,
} from '../setupGenerators';
import { presetDrafts } from './presets';

test.each(Object.values<IdpPresetDefaults>(IDP_PRESETS))(
  '$label starts with the rule that the generators write by default',
  ({ id }) => {
    const { claims } = parseAndValidateMatchClaims('', id);
    const { exact_claims, ...others } = claims as Record<string, object>;
    const { rule } = presetDrafts(id);
    expect(rule.mode).toBe('jit_human');
    expect(
      rule.conditions.map(({ field, claim, value }) => [field, claim, value]),
    ).toEqual([
      ...Object.keys(others).map((field) => [field, '', '']),
      ...Object.keys(exact_claims ?? {}).map((claim) => [
        'exact_claim',
        claim,
        '',
      ]),
    ]);
  },
);
