# Request spans (D3)

Apps describe their own requests in their logs; the worker reads them from
the guest journal (the vsock stream) and nothing else is installed in the
VM. Apps that log no spans still get the ingress counters and, later,
conntrack flows.

## Line
One JSON object per line on stdout (the journal), per request **handled**
(`span.kind = "server"`) or **made** (`"client"`). Names follow
OpenTelemetry's semantic conventions. A line whose message starts with `{`,
parses, and has `span.kind` server/client is a span; anything else is a
plain log line.

| Field | Need | Notes |
|---|---|---|
| `span.kind` | yes | `server` or `client` |
| `trace_id` | yes | 32 hex, from the incoming `traceparent` or new |
| `span_id` | yes | 16 hex |
| `parent_span_id` | no | the caller's span id from `traceparent` |
| `service.name` | no | default: the systemd unit (`<service>.service`) |
| `peer.service` | no | server: who called (from `baggage`); client: the called service |
| `server.address` / `server.port` | no | client: what it dialled; used as the peer when `peer.service` is absent |
| `http.request.method`, `http.route` | no | the route template, not the raw path |
| `http.response.status_code` | no | absent with `error.type` counts as 500, absent alone as 200 |
| `error.type` | no | set when the request failed without a status (timeout, refused) |
| `duration_ms` | yes | float |
| `start_unix_ms` | no | default: the journal entry's time |

## Propagation
- Callers send W3C `traceparent: 00-<trace_id>-<span_id>-01` and
  `baggage: peer.service=<own name>`; the worker ingress forwards headers
  untouched.
- Servers take `trace_id` and `parent_span_id` from `traceparent` (a new
  trace when absent) and `peer.service` from `baggage`.

## What the worker keeps (per VM)
- **Counters** per key, cumulative since the VM's guest channel opened:
  `server <caller|-> -> <service>` and `client <service> -> <peer|->`;
  requests, 4xx, 5xx, latency sum/max and the histogram below. Sent as
  `VmSample.spans` / `VmStatus.spans`; at most 64 keys, then `other`.
- **Latency histogram** (also on proxy paths and ingress calls): counts per
  upper bound 1 2 5 10 25 50 100 250 500 1000 2500 5000 10000 ms, then one
  bucket for longer (`EndpointStats.latencyBuckets`).
- **Recent spans:** the newest `guest_spans_kept` per service (worker config,
  Nix default 256), answered by `Worker.trace(traceId)`.

## Control plane
- `getRequestSeries(worker, vm, since, key)`: empty key reads the VM's proxy
  totals; a key reads one span pair or ingress call (`<service> <- <caller
  vm>`) from the `request_keys` table. Points carry the cumulative
  histogram; percentiles come from the difference between points.
- `getTrace(traceId)` asks every connected worker and merges the spans by
  start time. A worker that does not answer adds none; spans past a
  worker's buffer are gone.
- devtools: `pcr-test cp trace <id>`, `pcr-test cp requests <worker> <vm>
  [--key …]` (p50/p95/p99 per point as bucket bounds).
- Console: a link's p50/p95/p99 are bucket bounds over everything counted
  since each VM started (ingress call counters).

## Flows
Every connection a VM opens, whether or not its app logs anything.
- **Worker** (`observe/conntrack.rs`, `observe/flows.rs`): each sample dumps
  the host's IPv4 conntrack table over netlink (`NETLINK_NETFILTER`, needs
  `CAP_NET_ADMIN` and `net.netfilter.nf_conntrack_acct = 1`, both set by
  the worker module). Connections whose source is one of its VMs add up
  per (VM, destination IP, port, protocol): bytes and packets each way and
  connections opened (cumulative, counted per conntrack id, so closed ones
  stay counted), and connections open now (TCP established, or any live
  UDP/ICMP entry). 128 destinations per VM, then `0.0.0.0:0`.
  `VmSample.flows` / `FlowStats.peer`: `vm:<id>` (a VM on this worker),
  `ingress` (the ingress port), else empty. When conntrack can't be read,
  it warns once and reports no flows.
- **Each flow once:** only the worker running the source VM reports it.
  The receiving side of a cross-worker flow is behind NAT, and the host's
  own connections are not counted.
- **Verdict** (control plane `topology.rs`, `VmNode.flows`): `declared`
  for a flow through the ingress from a VM whose services declare calls,
  or to a host and port an `external` fact of its services names (with that
  system's name); `platform` for port 53; anything else `undeclared`. That
  includes a direct VM-to-VM connection, because calls go through the
  ingress. Conntrack can't see the `Host` header, so a call the ingress
  refuses (undeclared) still reads `declared` here; the ingress's 403
  counters are the source for that.
- **History:** table `flows` per tier; `getFlowSeries(since)`.
- **devtools:** `pcr-test cp flows` (now, with verdicts) and `cp flow-series
  [--since]`.
- **Console:** `flow` links (VM to VM directly) and `external` links (to a
  card per external system or address) carry the counts. Undeclared ones
  are dotted, and the link panel lists bytes, connections and each flow's
  verdict.
- **Not yet:** names for externals from DNS (the plan's DNS-filter log; the
  worker's dnsmasq doesn't log queries). An external matches only by the IP
  its fact names.
