## Summary

<!-- What problem does this solve, and what is in and out of scope? -->

## Verification

<!-- List the commands, tests, or smoke scenario you ran and their results. -->

## Checklist

- [ ] `CHANGELOG.md` has an `Unreleased` entry for the user-visible change, or the PR has the `no-changelog` label.
- [ ] Code, repository docs, documentation site, and registry or repository listings describe the same behavior.
- [ ] Docs, site, and CI checks relevant to this change pass, and the commands are listed above.
- [ ] Public claims match `positioning.yml` and the supported Anthropic, OpenAI, Gemini, and xAI API-key and OAuth scope, including native operation and credential limits.
- [ ] If files under `web/` changed: `web/PRODUCT.md` and `web/DESIGN.md` invariants hold, `cd web && bun run check:ui && bun run lint && bun run typecheck` pass, and desktop (`1440px`) + mobile (`390px`) layouts are verified.
- [ ] No credentials, tokens, proxy keys, production data, or private hostnames appear in the diff, logs, or screenshots.
