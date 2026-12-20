# Model support and credential selection

## 0. Isolated setup

Use the integration fixtures below. They start local SQLite and loopback endpoints with synthetic credentials. No external account or manual database edit is required. Run from the workspace root.

```sh
cargo test -p cc-lb-server --no-default-features --features sqlite --test integration -- public_image_model_filters model_support_crosses backend_codex_images
cargo test -p cc-lb-engine --test integration -- codex_model_tier_routing
cargo test -p cc-lb-control --lib model_support
```

## Checks

| Given | Action | Pass condition |
|---|---|---|
| One subscription and one API key | POST `/openai/v1/images/generations` with the managed bearer and a model | GPT Image 2 uses the subscription. Both 2.5 and 2.6 variants use the API on the first attempt with the requested model intact. |
| Only a subscription | Request an unsupported explicit image model | The proxy returns 503 without contacting the subscription. |
| API key, WIF and subscription | Return 429 on the first eligible image attempt | WIF receives the retry. The subscription receives neither request. |
| A cold candidate and a confirmed model | Publish a different catalog, then advertise the requested model | The winner follows the existing order, changes to the confirmed candidate, then returns to the original order. |
| Separate scheduler and proxy caches | Publish a method change and reload from SQLite, then change project ownership | The method changes from excluded to eligible. The old project's evidence no longer applies. |
| A token with list-only permission | Rotate to inference permission and expire it | Only the matching operation is denied. Expired grants no longer determine eligibility. |

Record each result as pass, fail or blocked. These fixtures verify routing and use a simulated provider. Checking a real bill requires a dedicated linked account and a comparison of its provider usage before and after an authorized request.
