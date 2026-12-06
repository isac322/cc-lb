---
title: Reference
description: Find configuration, admin API, metrics, and curated source notes for cc-lb.
slug: docs/reference
---

The reference section describes the interfaces an operator or integration needs to use cc-lb.

- [Configuration](/docs/reference/configuration/) lists the settings that shape the server, storage, admin surface, and scheduler.
- [Admin API](/docs/reference/admin-api/) groups the resource endpoints and concurrency rules.
- [Metrics](/docs/reference/metrics/) lists the first metrics to use during diagnosis.
- [Curated source notes](/docs/reference/source/runtime-management/) provide selected sections from canonical repository docs through a deterministic sync step.
- [Consistency contract](/docs/reference/source/consistency-contract/) lists what each admin response guarantees about persistence, audit, and convergence.

Published plugin crates and their versions are covered in the [plugin guide](/docs/plugins/author-guide/). The workspace release version is `{{CC_LB_VERSION}}`; plugin wire and runtime crates use their own package versions.
