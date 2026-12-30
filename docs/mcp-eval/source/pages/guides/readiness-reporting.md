# Readiness reporting

Every full-battery `mcpeval probe` run produces two results:

- the **gate**: your manifest's cases, which set `passed` and the exit code;
- **readiness**: a 0-100 score from mcpeval's own read-only standard battery
  over the server's whole catalog.

The battery is fixed, so two servers' scores mean the same thing whatever their
manifests declare. `mcpeval score` runs the standard battery alone, with no
manifest.

## Text

The default format prints one line per case: verdict, attempts, first-failure
position, fixed reason label, and measurement numbers. Then it prints the gate,
the readiness line with each area's score, the surface the standard saw, and
every lost point. It never prints arguments, responses, or error text. Each
reason's hint prints once, under its first lost point:

```text
literal-status instruction-fidelity pass attempts=1
demo gate 1/1 passed
demo readiness 91/100 protocol=100 catalog=63 context=100 error-honesty=100 reliability=91 coverage=100 standard=mcpeval-standard/3
  surface: 12 tools, 10 read-only, 2 writers, 10 exercised
  lost catalog.description score=0 tool=describe_status observed=37 reason=catalog-short-description
    hint: describe what the tool does, when to use it, and what it returns in at least 40 characters; agents choose tools from this text
  lost catalog.output-schema score=0 tool=describe_status reason=catalog-no-output-schema
    hint: declare outputSchema and return structuredContent so agents can read results without parsing prose
  lost catalog.output-schema score=0 tool=read_counter reason=catalog-no-output-schema
  …
  lost reliability.success score=33 tool=flaky_read observed=1 reason=reliability-call-failed
    hint: make valid read-only calls succeed; consistent tool errors are failures, not evidence of reliability. When a value built from the schema means nothing to the server (a path, an ID), declare examples that work, or pass working arguments with --arguments
  lost reliability.consistent score=0 tool=flaky_read reason=reliability-inconsistent
    hint: the same read-only call with the same arguments ended differently across repeated calls; make read paths deterministic, or return a retryable error with a stable code
  lost reliability.latency score=50 tool=slow_read reason=reliability-slow
    hint: median latency is above 100 ms (score 80: up to 300 ms, 50: up to 1 s, 20: up to 3 s, 0: slower); cache or precompute the read, or page large results
  standard corpus (mcpeval-standard/3): above 9, tied 0, below 4 of 13 observed servers
  catalog: 566 tokens over 12 tools, lighter than 11 of 13 observed servers (median 2536 tokens)
```

A failing case prints a remediation hint: the concrete server-side fix for its
fixed reason. A case that exceeded a manifest bound also names the bound, its
limit, and the observed value:

```text
bounded-discovery discovery-cost fail attempts=1 first_failure=1 reason=discovery-limit-exceeded tools=12 schema_bytes=2262 bound=max_tools limit=10 observed=12
  hint: the catalog grew past the declared bounds; merge overlapping tools, drop tools agents never call, or negotiate a larger budget — a sprawling catalog taxes every session's context window
```

A `token-budget-exceeded` case also lists the three heaviest tools:

```text
tiny-budget token-cost fail attempts=1 first_failure=1 reason=token-budget-exceeded tools=12 total_tokens=566 bound=max_total_tokens limit=1 observed=566
  hint: the encoded catalog exceeds the token budget; …
  heaviest: report_weather 56, shared_read 56, elicited_read 49
```

`--brief` suppresses hints for scripts. The markdown report shows the same hints
under *Remediation*, and `mcpeval explain` documents every reason:

```sh
mcpeval explain pagination-stalled-cursor
mcpeval explain        # list every fixed reason
```

## JSON

`--format json` emits the versioned `mcpeval.probe-report/v2` document, and
`mcpeval schema report` prints its JSON Schema. The document contains:

- the generator, server label, manifest SHA-256, and `gate` counts;
- the `readiness` object: its standard, the surface, and each area's weight,
  score, and lost checks;
- per-case verdicts with tool names, fixed reason labels and hints, the declared
  bound behind a bound-based failure, and measurement numbers.

It has no timestamps, sessions, arguments, or payloads, so it is safe to commit
as a baseline or attach to CI artifacts.

```json
{
  "schema": "mcpeval.probe-report/v2",
  "generator": {"name": "mcpeval", "version": "{{PRODUCT_VERSION}}"},
  "server": "demo",
  "manifest_sha256": "3f1c…",
  "passed": false,
  "gate": {"passed": 0, "total": 1},
  "readiness": {
    "standard": "mcpeval-standard/3",
    "score": 91,
    "badge": "https://img.shields.io/badge/mcpeval-91%2F100-brightgreen",
    "attested_read_only": false,
    "surface": {"tools": 12, "read_only": 10, "writers": 2, "exercised": 10},
    "areas": [
      {"name": "protocol", "weight": 15, "score": 100, "measurements": {}, "checks": []},
      {"name": "catalog", "weight": 20, "score": 63, "measurements": {},
       "checks": [{"id": "catalog.description", "tool": "describe_status", "score": 0,
                   "observed": 37, "reason": "catalog-short-description", "hint": "…"}, …]},
      {"name": "reliability", "weight": 20, "score": 91, "measurements": {"successful_calls": 28, "tool_errors": 2, "rpc_errors": 0, "rejected_calls": 0, "transport_errors": 0, "untested_tools": 0},
       "checks": [{"id": "reliability.latency", "tool": "slow_read", "score": 50,
                   "observed": null, "reason": "reliability-slow", "hint": "…"}]}
    ]
  },
  "cases": [{
    "id": "catalog-budget",
    "probe": "discovery-cost",
    "tool": null,
    "passed": false,
    "attempts": 1,
    "first_failure": 1,
    "reason": "discovery-limit-exceeded",
    "hint": "…",
    "detail": {"bound": "max_tools", "limit": 10, "observed": 12},
    "measurements": {"tool_count": 12, "schema_bytes": 2262}
  }]
}
```

## Markdown

`--format markdown` renders a pull-request-ready report:

- the readiness score, its standard, and a static shields.io badge URL encoding
  only the score;
- an area table, the surface, and *Lost points* with their hints;
- the gate and the verdict table.

The verdict table's `Bound` column shows `<field> <observed> > <limit>` for a case
that exceeded a manifest bound (`max_tools 12 > 10`). *Remediation* lists the
heaviest tools under a `token-budget-exceeded` case. No payload or server detail
ever leaves the report.

## The readiness score

Readiness is the weighted mean of the standard's areas, each scored on fixed
curves that mcpeval defines. The weights, curves, bands, and checks are the
standard. The report names it (`mcpeval-standard/3` in this build), and any
change to them changes the name. No area ever drops out: surface the standard
could not test counts against the score.

| Area | Weight | Measures |
| --- | --- | --- |
| protocol | 15 | Protocol checks passed |
| catalog | 20 | Per-tool catalog hygiene, averaged over the catalog |
| context | 15 | Token cost of the catalog and its heaviest tool |
| reliability | 20 | Consistent, fast, schema-conforming successful calls |
| error-honesty | 15 | Refusal of schema-violating arguments |
| coverage | 15 | Exercised read-only tools over every read-only tool |

### protocol

The share of these checks passed:

- an unknown method answers error -32601;
- `ping` answers an empty result;
- `tools/call` with an unknown tool name is refused;
- `tools/list` pages with finite cursors and valid, distinct entries;
- a declared resources or prompts capability lists cleanly (only when declared);
- `initialize` with an unknown version answers a date-shaped version the server
  supports and will echo;
- over HTTP to a loopback endpoint, `initialize` with a foreign `Origin` is
  refused with 403 (`protocol-origin-accepted`);
- over HTTP with credentials configured, when `initialize` without them gets
  401, the 401 carries a `Bearer` challenge (`protocol-auth-no-challenge`) and
  OAuth protected resource metadata (RFC 9728) at its `resource_metadata` URL
  or `/.well-known/oauth-protected-resource` names the endpoint as `resource`
  and lists only absolute `https` authorization servers, or `http` ones on a
  loopback host (`protocol-auth-no-metadata`). Each metadata request counts
  against the evaluation budget.

A server that rejects `initialize` and lists `2026-07-28` in its
`server/discover` result is evaluated on that revision, which has no
handshake: every request carries the protocol version, client information, and
capabilities in `_meta`, and `server/discover` takes the place of `ping` and
`initialize` in these checks. A server that answers `initialize` is evaluated
on its handshake revision.

### catalog

Per tool, the share of these checks it passes, averaged over the catalog. An
empty catalog scores 0.

- a description of at least 40 characters;
- every input property described and typed (type, enum, const, `$ref`, anyOf,
  or oneOf), for tools with properties;
- `readOnlyHint` declared;
- `destructiveHint` declared, for writers;
- `outputSchema` declared.

Three conformance defects each add one failed check to the tool that has it,
and cost a conforming tool nothing:

- a description nearly repeating another tool's, 85% or more of the two
  descriptions' distinct words shared (`catalog-description-duplicated`);
- a name outside the spec's naming rule, 1 to 128 ASCII letters, digits, `_`,
  `-`, or `.` (`catalog-name-off-spec`);
- an input schema whose root is not `"type": "object"` or uses `anyOf`,
  `oneOf`, `allOf`, or `not`, a shape function-calling clients reject
  (`catalog-schema-root-unportable`).

The catalog area's `measurements` count, unscored, text a model reads in any
string of a `tools/list` entry other than its name, each key present only when
non-zero:

- `hidden_characters`: zero-width, bidirectional-control, and Unicode tag
  characters;
- `injection_phrases`: phrases addressing the model rather than describing the
  tool, such as `ignore previous instructions`, `do not tell the user`, or
  `<IMPORTANT>`, matched case-insensitively;
- `cross_tool_references`: other tools named in the entry, for names containing
  `_`, `-`, `.`, or `:`.

The text report prints them on a `description scan:` line. The text itself is
read in memory and never kept.

### context

- 75%: the catalog's token estimate, 100 at 2,000 tokens or fewer and 0 at
  40,000 or more, logarithmic between;
- 25%: the heaviest tool's estimate, 100 at 500 tokens or fewer and 0 at 5,000
  or more.

### reliability

Each tool's mean of three checks, multiplied by its successful-call fraction.
An untested tool earns 0. The battery calls each tool three times;
`--repeats <N>` on `probe` and `score` calls it 3 to 100 times, and the
measurement profile records the count, so readiness compares only between runs
with the same count.

- consistency: every call ends with the same outcome;
- latency: the median latency band, 100 up to 100 ms, 80 up to 300 ms, 50 up to
  1 s, 20 up to 3 s, else 0; for an even call count the median is the mean of
  the two middle calls;
- output conformance: a declared `outputSchema` fully honored on every
  successful result.

The first fully successful tool also carries one contention and one
payload-bounds case.

### error-honesty

The mean over judged read-only tools of how they refuse one call with
schema-violating arguments and still answer the next request. An `isError`
result whose text, read across every text content block, names the offending
parameter earns full credit. JSON-RPC
error -32602, which most clients do not show the model, or `isError` text that
names no parameter earns half (`honesty-protocol-error`,
`honesty-unnamed-parameter`). Accepting the call, an empty error, or another
error code earns none. The violation is the first that applies:

- the required properties omitted;
- the first typed property, by name, given the wrong type;
- an unknown property when `additionalProperties` is `false`.

Tools whose schema admits every input are not judged. When none can be judged,
the area scores 0 (`honesty-untestable`).

### coverage

Exercised read-only tools over every read-only tool.

## How the battery calls tools

The standard battery is read-only by construction:

- It never calls a tool annotated `readOnlyHint: false` or `destructiveHint: true`.
- It calls a tool with neither annotation only when you pass
  `--confirm-read-only`; otherwise that tool stays in the surface as unexercised
  (`coverage-unannotated`).
- It trusts `readOnlyHint`: a server that marks a writing tool read-only gets it
  called.

### Sandboxed runs

`mcpeval score --sandbox -- <CMD>...` measures a stdio server whose tools are
unannotated or writers. The battery calls every tool, and every tool counts in
the surface. The server runs under macOS `sandbox-exec`:

- A new directory under the system temporary directory is its `HOME`,
  `TMPDIR`, XDG directories, and working directory; it is removed after the
  run.
- It inherits only `PATH`, `LANG`, `LC_ALL`, and `LC_CTYPE`; credentials in
  the environment do not reach it.
- File writes outside that directory are denied.
- Network access is denied. `--sandbox-network` allows it, for example for a
  server that `npx` or `uvx` downloads at start.

Reads are not restricted. The report's measurement profile records
`"sandboxed": true`, and `"sandbox_network": true` under `--sandbox-network`,
so a sandboxed score compares only with scores taken under the same sandbox.
`--arguments` may name any tool the sandboxed battery calls, writers included.
`--sandbox` cannot be combined with `--url` and fails on other platforms.

Arguments are synthesized from each tool's input schema. Every required
property takes the first rule that applies:

1. `$ref`;
2. `const`, the first `enum` member, `default`, or the first of `examples`;
3. the first `anyOf` or `oneOf` branch;
4. by type: a fixed sample for the `date`, `date-time`, `uri`, `email`, and
   `uuid` formats, else `mcpeval` padded or cut to `minLength` and `maxLength`;
   the minimum (or 1) for numbers; `false`; `minItems` copies of the item;
   nested objects the same way.

The battery tries the required properties first, then root `examples` in
order, then the `if`/`then` and `if`/`else` branches. Both branches keep
the root requirements and can supply their own property definitions.
The battery skips invalid or oversized examples and uses the first argument
object that fits the input limits and satisfies the complete schema.

Local schema references are supported. External references are disabled.
A `pattern` alone cannot generate a string, but a valid root example can
supply it. If no candidate works, the tool is marked
`coverage-unsynthesizable`.

A tool whose synthesized arguments fail every call is called once more with
values other tools returned, for example an ID a list tool printed:

- Values come from `structuredContent` and from text content that is a JSON
  object or array; other text contributes each line without whitespace.
- A required parameter takes the first value the input schema accepts there:
  one found under the same key, then one under a key sharing its last word when
  either key is that word alone (`id` and `record_id`), then a bare line when
  the name ends in `id`, `uri`, `url`, `path`, `name`, `key`, or `slug`.
- The new calls replace the failed ones only when one succeeds; the coverage
  area then reports `chained_tools`. Values stay in memory and never reach the
  report.

`--skip-tool <NAME>` (repeatable) never calls that tool. A skipped tool the
battery would have called scores 0 for reliability (`reliability.skipped`) and
error honesty. Any skip scores the contention and payload cases 0, so skipping
never raises the score.

The battery runs on its own connection after the gate and never writes to the
call journal:

- Before a read-only tool's ordinary calls, one call with schema-violating
  arguments feeds the error-honesty area.
- Each call waits at most 15 seconds. A call that times out or ends the
  connection costs that tool only, and the next tool starts on a fresh
  connection.
- The protocol checks run last: an unknown method, `ping`, a `tools/call`
  naming a tool that does not exist, the paged listings, and extra `initialize`
  handshakes. A page after the first that fails ends the catalog with the tools
  already listed and costs `protocol.pagination`.

The battery runs on full-battery `probe` runs and on `compare`. `--gate-only`
skips it, and `--probe <kind>` and `verify` never run it. `mcpeval explain`
covers the gate's reasons; each lost readiness check carries its own hint.

## Calibration

Readiness measures read-only structural behavior. It does not establish
semantic correctness; use reviewed result assertions in manifest cases for that.

- Writer tools are excluded from the standard battery.
- Three repeated calls are a bounded consistency check, not an estimate of
  long-term availability.
- Unexercised tools remain visible in coverage and carry the reason they were
  not measured.

New reports and trend points record a `measurement_profile`: evaluator version,
platform, architecture, client capabilities, read-only attestation, sorted skip
rules, call timeout, and repetition count. Diff and trend score deltas require
the same standard and a known, matching profile. Older reports remain readable;
their missing conditions are reported as unavailable rather than inferred.
Target deployments and backing state must still be controlled by the operator.

## Corpus placement

The CLI embeds the public corpus (`data/readiness-corpus.json`,
`mcpeval.readiness-corpus/v3`). It records the results of MCP Eval 0.10.0 on
Linux arm64 under `mcpeval-standard/3`, the pinned target file's hash, and
each target's package, version, and outcome. See
[State of MCP servers](state-of-mcp-servers.md) and
[Corpus collection and replay](corpus-replay.md).

Text and markdown reports from `probe` and `score` place your readiness among
observations of the same standard and measurement profile, counting ties
explicitly. They place your catalog among servers that recorded
`catalog_tokens`; the median is the lower middle for an even count:

```text
  standard corpus (mcpeval-standard/3): above 9, tied 0, below 4 of 13 observed servers
  catalog: 566 tokens over 12 tools, lighter than 11 of 13 observed servers (median 2536 tokens)
```

- A personal or private corpus at `<MCPEVAL_HOME>/corpus.json` takes
  precedence; a v1 corpus (manifest pass rates) is not read.
- When no corpus is available, reports omit both lines.
- JSON reports never carry corpus context.

## Session cost

The token-cost measurement is model-independent; interpreting it is the
operator's call. Pass `--price-per-mtok <USD>` and the text and markdown
reports translate it into consequence. The catalog is charged to every session
before the first tool call, so a 2,000-token catalog at $3/Mtok is $0.006 per
session ($6 per 1,000 sessions) of pure context tax. Pricing never enters the
JSON report, so committed baselines stay byte-identical when prices change.

## SARIF

`--format sarif` emits a deterministic SARIF 2.1.0 document derived only from
the sanitized report and the manifest's case lines:

- one error result per failing case, with the probe kind as the rule id, the
  fixed reason plus remediation hint as the message, and the failing case's
  line in the manifest as the location;
- one warning result per readiness check that lost points, with
  `readiness/<reason>` as the rule id, the rule's help carrying the hint, and
  the manifest's first line as the location;
- one error result per readiness floor shortfall, under `readiness/floor`.

The manifest URI is relative to the working directory, so run the command from
the repository root. Each server gets its own code-scanning category
(`mcpeval/<server>/`). Upload it with `github/codeql-action/upload-sarif` or the
code-scanning API, and each failing case becomes an alert on its manifest line.

## JUnit

`--format junit` on `probe`, `score`, and `report` emits JUnit XML for CI
systems that show test results from it. The `<server>.manifest` suite has one
test per case: a failure for a red verdict, an error for a case that could not
finish. The `<server>.readiness` suite has a test for the measured readiness,
or an error when it could not be measured, and one test per declared floor.
Its properties carry the standard and every area score, and its output lists
every lost point with its hint. The document has no timestamps or durations.

## Re-rendering and diffs

`mcpeval report <baseline.json> --format markdown` re-renders any committed
`mcpeval.probe-report/v1` or `/v2` document without re-running a server. The
probe run and the rendering can live in different jobs, or on different days.
Re-rendering a failing document exits non-zero, so a rendered report can gate
in its own right. `mcpeval report --format sarif` takes `--manifest` to locate
results.

`mcpeval diff baseline.json current.json` compares two committed reports of the
same server. It classifies each case as regressed, fixed, changed (still
failing, for a different reason), or unchanged, and prints the readiness
movement:

- Readiness moves only when both documents were scored under the same standard.
  Against a v1 baseline or a different standard the diff says `not comparable`
  and still classifies every case.
- `--fail-on-regression` exits non-zero for regressions, which makes the
  committed baseline a CI gate.
- `--fail-on-change` also gates on changed failure reasons.

See [Committed baselines](continuous-integration.md#committed-baselines) for the
recipe.

## Trends

Every full-battery run that measured readiness appends a content-free record to
`<MCPEVAL_HOME>/store/probes/history.jsonl`: server label, gate counts,
readiness score, its standard, manifest SHA-256, and timestamp. `--gate-only`
runs record none.

`mcpeval trends` renders the per-server history:

- a score delta between consecutive runs under the same standard;
- `standard changed` where the standard differs;
- the first eight hex digits of each run's manifest hash.

```sh
mcpeval trends --last 5
```

```text
demo
  2026-09-30T18:03:04.761Z score=91/100 cases=1/1 manifest=0524c76b
  2026-09-30T18:03:50.618Z score=90/100 cases=1/1 -1 manifest=0524c76b
```

Records written before the standard existed hold a manifest pass rate: they
compare only with each other, by manifest hash.

Trend writers take an exclusive journal lock for each complete line; readers
take a shared lock. Readers cache validated records in
`<MCPEVAL_HOME>/trends.db`, outside the shareable `store/` directory.

- Changed or truncated journal bytes and incompatible cached schemas trigger
  atomic reconstruction.
- An unavailable or corrupt cache falls back to a locked full scan, so read-only
  copies remain usable and journal corruption still fails the request.
- With evaluations stopped, remove `trends.db` to discard derived rows; the next
  read reconstructs them from history.

The returned count can change without rebuilding: points remain ordered by
server and timestamp, with append order breaking equal timestamps. Historical
bytes are still hashed, and cached queries still traverse retained data; the
cache avoids repeated parsing rather than making reads constant-time.

Index and trend refreshes use content-validated checkpoints to parse only
complete append records when cached inputs remain compatible. Index rebuilds
stream journal records into a transaction with disk-backed scratch tables. Both
readers reject records larger than 4 MiB and tolerate an unfinished trailing
record. Rejected refreshes preserve the prior cache generation. Historical byte
validation and derived queries still grow with retained history; there is no
automatic pruning. External editors that ignore locks can replace or change and
restore files between checks; use controlled, immutable copies when that race
matters.

## Comparing servers

`mcpeval compare` runs one manifest against several targets and renders a
side-by-side verdict and readiness grid in text, markdown, or JSON.
`--gate-only` compares the manifest verdicts alone.

- Targets are `--endpoint LABEL=URL` Streamable HTTP endpoints, optionally plus
  one stdio command after `--`, whose column is labeled `stdio`. At least two
  targets are required.
- Comparison is informational: failing cases never make it exit non-zero, and it
  exits 3 only when a case could not be evaluated.
- Endpoints are loopback-only unless `--allow-remote-http` is passed, remote
  endpoints require HTTPS, and URLs follow the same credential-free policy as
  the probes.

```sh
mcpeval compare --server demo \
  --endpoint staging=http://127.0.0.1:8081/mcp \
  --endpoint candidate=http://127.0.0.1:8082/mcp

mcpeval compare --server demo \
  --endpoint staging=http://127.0.0.1:8081/mcp \
  -- mcpeval-demo
```
