---
title: License and provenance
description: Find the Apache-2.0 license, source repository, release version, and published plugin crates.
slug: docs/trust/license
---

The cc-lb workspace is licensed under [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The canonical source repository is [github.com/isac322/cc-lb](https://github.com/isac322/cc-lb).

## Release coordinates

- Workspace server version: `{{CC_LB_VERSION}}`
- Language: Rust, edition 2024
- Published plugin contract: wire `{{PLUGIN_WIRE_VERSION}}`, PDK `{{PLUGIN_PDK_VERSION}}`, runtime `{{PLUGIN_RUNTIME_VERSION}}`, conformance `{{PLUGIN_CONFORMANCE_VERSION}}`
- Website source: `site/`, built with Astro and Starlight through Bun

The site curates selected source documents through `site/scripts/sync-docs.ts`. It does not publish the repository's internal QA logs, local working paths, legacy Korean HTML, or obsolete provider references.

Third-party names appear only to describe compatibility. cc-lb is not affiliated with or endorsed by Anthropic.
