# Live-Tail Architecture

## Overview

The live-tail system provides real-time request logging and metrics streaming for the cc-lb admin dashboard. It uses a storage-first-write and subscribe-then-drain design to guarantee three core invariants. First, I1 ensures a truthful live indicator, meaning the dashboard's live state matches the actual SSE stream receiving fresh data within a bounded window. Second, I2 guarantees lossless delivery of durable final request rows from mount, including across disconnects, server restarts, and load-balancer failovers. In-flight partial snapshots are memory-only, best-effort updates: they are not replayed from storage and do not survive a producer restart. Third, I3 establishes that final-row guarantees are structural, built directly into the cursor protocol and write ordering, rather than relying on ad-hoc client polling. By writing final events to storage before broadcasting them, the system creates a single durable source of truth for the resumable event sequence.

## Component Diagram

```mermaid
graph TB
    subgraph ProducerInstanceA["Producer Instance A"]
        AssemblerA["RequestEventAssembler<br/>(lifecycle_event_assembler.rs:56)"]
        BusA["InMemoryBus A<br/>(event_bus.rs:219)"]
        SSEHandlerA["Admin SSE Handler A<br/>(events_routes.rs:82)"]
        PollerA["StorageTailPoller A<br/>(storage_tail_poller.rs:17)"]
        NotifierA["PgNotifier A<br/>(notifier.rs)"]
    end

    subgraph DB["Postgres Cluster"]
        Postgres["Postgres DB<br/>(or SQLite in single-instance)"]
    end

    subgraph ConsumerInstanceB["Consumer Instance B"]
        BusB["InMemoryBus B<br/>(event_bus.rs:219)"]
        SSEHandlerB["Admin SSE Handler B<br/>(events_routes.rs:82)"]
        PollerB["StorageTailPoller B<br/>(storage_tail_poller.rs:17)"]
        ListenerB["PgListener B<br/>(listener.rs)"]
    end

    ClientA["Client Browser A<br/>(useLiveEventStream)"]
    ClientB["Client Browser B<br/>(useLiveEventStream)"]

    %% Producer Instance A Flows
    AssemblerA -->|"RequestEventUpdate::Partial | Final"| BusA
    AssemblerA -->|"append_request_event(RequestEvent) -> cursor: u64"| Postgres
    BusA -->|"subscribe -> RequestEventUpdate"| SSEHandlerA
    Postgres -.->|"query_request_events_between_cursors(...)"| PollerA
    PollerA -->|"StorageTailUpdate { cursor, event }"| SSEHandlerA
    BusA -->|"RequestEventUpdate::Partial"| NotifierA
    NotifierA -->|"pg_notify(channel, bounded inline json)"| Postgres

    %% Cross-Instance Flows
    Postgres -.->|"LISTEN inline payload"| ListenerB
    ListenerB -->|"RequestEventUpdate::Partial"| BusB

    %% Consumer Instance B Flows
    BusB -->|"subscribe -> RequestEventUpdate"| SSEHandlerB
    Postgres -.->|"query_request_events_between_cursors(...)"| PollerB
    PollerB -->|"StorageTailUpdate { cursor, event }"| SSEHandlerB

    %% Client Delivery
    SSEHandlerA -->|"adjacent-tagged SSE frames<br/>event: message | remove | reset | heartbeat | cursor<br/>id: &lt;cursor&gt;"| ClientA
    SSEHandlerB -->|"adjacent-tagged SSE frames<br/>event: message | remove | reset | heartbeat | cursor<br/>id: &lt;cursor&gt;"| ClientB
```

## Scoped request lifecycles

Upstream and provider filters apply to each request snapshot. A request can start
on upstream A and finish on B after failover. If a stream emitted its partial but
the final falls outside that stream's scope, it sends `event: remove` with
`{"event_id":"..."}` instead of the out-of-scope final. Clients remove only that
partial and remember its identity to reject late partials. History remains
attributed to the final upstream; unfiltered streams keep their existing frames.

Retractions from the request bus retain the last durable bookmark. Storage-tail
retractions carry the committed cursor. Tracking is connection-local and bounded
to 10,000 active partials; exceeding that limit sends `reset` with reason
`partial_cap`. On scoped reconnects, clients discard retained partials because
filtered history cannot replay completions that moved outside the scope.

## Sequence Diagram: Full Request Lifecycle

```mermaid
sequenceDiagram
    autonumber
    actor Client as Client (SSE Browser)
    participant Admin as Admin API
    participant Storage as Storage
    participant Assembler as LifecycleAssembler
    participant Bus as InMemoryBus
    participant Notifier as PgNotifier
    participant Listener as PgListener (Instance B)
    participant CBus as Consumer InMemoryBus
    participant CAdmin as Consumer Admin API
    actor CClient as Consumer Client

    %% Handshake & Backfill
    Client->>Admin: GET /admin/v1/events/stream (Last-Event-ID)
    Admin->>Storage: current_request_event_cursor()
    Storage-->>Admin: current_cursor
    Admin->>Storage: query_request_events_between_cursors(start, current, 500)
    Storage-->>Admin: backfill events
    Admin->>Client: emit backfilled events
    Note over Client,Admin: I2 Lossless: Backfill drain ensures no events are missed from mount
    Admin->>Client: event: cursor, id: <current>
    Note over Client,Admin: I1 Truthful Live: event: cursor bookmark IS the truth of live

    %% Live Event Flow (Local)
    Note over Assembler: Proxy request lands; Lifecycle events observed
    loop 8 Memory-Only Emission Triggers
        Assembler->>Bus: RequestEventUpdate::Partial
        Bus->>Admin: RequestEventUpdate::Partial
        Admin->>Client: SSE frame (event: message, id: last_finalized_cursor)
        Bus->>Notifier: RequestEventUpdate::Partial
        alt Fits inline or trims below 7500 bytes
            Notifier->>Listener: pg_notify(channel, inline json)
            Listener->>CBus: RequestEventUpdate::Partial
            CBus->>CAdmin: RequestEventUpdate::Partial
            CAdmin->>CClient: SSE frame (event: message, id: last_finalized_cursor)
        else Still exceeds limit after trimming
            Note over Notifier: Dropped (payload_too_large); peer receives Final via storage-tail
        end
    end

    Note over Assembler,Bus: Triggers are request_started, parse_completed, auth_completed, route_completed, upstream_response_started, usage_observed, stream_completed, and request_terminated; partial snapshots are never persisted

    %% Finalization
    Assembler->>Storage: append_request_event(RequestEvent)
    Storage-->>Assembler: cursor
    Note over Assembler,Storage: I3 Structural: Storage-first-write guarantees monotonic ordering
    Assembler->>Bus: RequestEventUpdate::Final { event, cursor }
    Bus->>Admin: RequestEventUpdate::Final
    Admin->>Client: SSE frame (event: message, id: last_finalized_cursor)
    Note over Client,Admin: Cursor advances only on finalized storage-tail delivery

    %% Cross-instance Final Delivery via Storage Tail
    Note over Listener,CBus: StorageTailPoller B polls Postgres for new finalized events
    Listener->>Storage: query_request_events_between_cursors(last_seen, current, 500)
    Storage-->>Listener: StorageTailUpdate { cursor, event }
    Listener->>CBus: StorageTailUpdate { cursor, event }
    CBus->>CAdmin: StorageTailUpdate { cursor, event }
    CAdmin->>CClient: SSE frame (event: message, id: cursor)
    Note over CClient,CAdmin: storage-tail ensures no gap in cross-instance final delivery
```

## Reset Reasons and Protocol Invariants

### Reset Reasons

The server emits an `event: reset` frame to force the client to clear its local state and resync from scratch. This happens under three specific conditions:

1. `backfill_cap`: The storage backfill returns 500 matching events (`BACKFILL_MAX_EVENTS`), after applying the active filters. The cap counts matching events, not raw cursor distance, so a large gap with sparse matches does not trigger a reset by itself. The server sends the reset with the last safely emitted cursor as its SSE id and closes the stream. Clients may use that id as a resume point when their recovery path performs REST delta; the protocol does not require a particular client recovery sequence. Filter-before-cap paging and exhausted-delta cursor advancement prevent filtered gaps from being skipped.
2. `bus_lagged`: The SSE subscriber's tokio broadcast receiver lags behind the publisher, resulting in a `Lagged(n)` error. This indicates that the consumer instance or client connection is slower than the event emission rate.
3. `storage_error`: The storage tail poll fails due to database health issues or query timeouts.

### Protocol Invariants

- **Event ID Unification**: The `event_id` is a single, lifecycle-generated UUID v7 key that is threaded through the entire pipeline. It identifies the request from the initial partial update to the final database row and the SSE payload. The SSE frame `id:` is the cursor instead. This prevents duplicate rows and ensures consistent identity.
- **Cursor Semantics**: The `last_finalized_cursor` advances only from ordered storage-tail delivery. Local bus events (both partial and final) are emitted immediately to minimize latency, but they do not advance the client's resume watermark. This is because local bus events can race with the storage tail. The client uses the cursor to resume the stream safely without missing durable final rows, as implemented in [`handle_events_stream`](../crates/cc-lb-admin/src/events_routes.rs#L84). Clients must bookmark the SSE frame `id`, not `payload.cursor`, which for a local bus event can sit above rows from other replicas. After moving to another replica a stream can repeat events, so clients deduplicate by `event_id`.
- **PostgreSQL Cursor**: `seq` is assigned at insert but visible at commit, so a lower `seq` can appear after a higher one. The cursor advances to a visible `seq` only after every transaction that held a write lock on `request_events_v1` at that moment has finished. The first cursor after startup waits at most 5 s for them, so that a stalled writer cannot stop the process from serving. If a slower writer commits later, a live log opened before that commit misses its events until it is reloaded.

## See Also

- [Live-Tail Grafana Dashboard Guide](live-tail-dashboard.md)
- [Live-Tail Load Testing Guide](live-tail-load-testing.md)
