# Changelog

## Unreleased

## 0.11.0 - 2026-12-30

### Fixed

- Argument synthesis satisfies root `if`/`then`/`else` and a conforming root `examples` entry, so a tool whose required-only object fails the complete schema can still be called.

### Changed

- `MCPEVAL_HTTP_HEADERS` rejects `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*`, which mcpeval sets itself.
- `protocol-negotiation` rejects `2026-07-28` as `bogus_version`.
- The guidance report schema accepts `2026-07-28` as `protocol_version`.
- The bundled readiness corpus measures 13 of 34 pinned public servers with MCP Eval 0.11.0 on Linux arm64.

### Added

- `mcpeval probe`, `score`, `guidance`, and `init` evaluate servers on MCP revision `2026-07-28`, which has no `initialize` handshake. A server that rejects `initialize` and lists that version in `server/discover` gets the protocol version, client information, and capabilities in `_meta` on every request. A server that answers `initialize` is evaluated on its handshake revision.
- On that revision, Streamable HTTP requests carry `Mcp-Method`, `Mcp-Name`, and the `Mcp-Param-*` headers a tool's `x-mcp-header` annotations ask for, and no session header. A tool with an invalid annotation is left out of the catalog with a warning.
- On that revision, the sampling and elicitation probes answer `input_required` results, the subscription probe uses `subscriptions/listen`, and HTTP cancellation closes the response stream.
- `mcpeval shim-http` forwards the `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*` request headers.

### Upgrade notes

- Remove `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*` from `MCPEVAL_HTTP_HEADERS`. mcpeval sets them and rejects them there.
- Regenerate readiness baselines with 0.11.0 before using the readiness drop gate. Readiness comparisons require matching measurement profiles, including the evaluator version.

## 0.10.0 - 2026-12-23

### Fixed

- The npm installer downloads binaries and checksums from GitHub Releases.
- Installed binaries include the public readiness corpus for matching reports.
- `mcpeval serve` `list_findings` advertises finding items as objects so the catalog stays within the context score floor. `get_finding` still advertises the full Finding schema.
- `mcpeval serve` returns 400 when `Content-Length` is not an integer.

### Changed
- `mcpeval serve` and `mcpeval shim-http` share loopback HTTP request parsing. Header limits stay 16 KiB and 64 KiB.
- `mcpeval serve` `get_finding` returns `isError` for an unknown `finding_id`. With an empty findings store, the standard battery counts the failed lookup against reliability and coverage.
- `mcpeval serve` `run_probe` rejects unknown arguments, including `allow_mutation` and `allow_remote_http`.
- `mcpeval serve` `list_findings` and `get_finding` return Finding JSON in `structuredContent`, matching `mcpeval findings --format json`, and keep a text content block. `structuredContent.text` is no longer returned for these two tools.

### Added

- `mcpeval conformance` wraps `npx --yes @modelcontextprotocol/conformance@0.2.0 server` or reads an official `checks.json`. Readiness weights are unchanged.
- The bundled readiness corpus measures 13 of 34 pinned public servers with MCP Eval 0.10.0 on Linux arm64.
- `mcpeval fleet --confirm-read-only` attests that unannotated tools are read-only, so the standard battery calls them. The default remains unattested.
- `mcpeval serve` `run_probe` accepts `confirm_read_only`, `skip_tools`, and inline `arguments`, matching the CLI standard-battery rules. Mutation and remote HTTP stay disabled.
- Streamable HTTP sampling and elicitation probes answer server sub-requests with the same stub replies as stdio, including servers that wait for the reply POST before finishing the tool call.
- `mcpeval serve` returns HTTP 503 when the worker queue is full.

### Upgrade notes

- Clients that read `structuredContent.text` from `list_findings` or `get_finding` should read the text content block or consume the Finding JSON in `structuredContent`.
- Regenerate readiness baselines with 0.10.0 before using the readiness drop gate. Readiness comparisons require matching measurement profiles, including the evaluator version.

## 0.9.1 - 2026-11-23

### Fixed

- Readiness records sandbox and network settings from the target used for the run. The same confinement determines whether the battery can call writer tools.
- The battery records when a skipped tool blocks the contention and payload checks so scoring applies the corresponding penalties.
- HTTP payload probes use HTTP response handling. Stdio payload probes can recover from an oversized frame rejected by the transport.
- Manual binary backfills build the requested tag. Distribution recovery verifies the tagged release with the workflow's tooling.

### Upgrade notes

- Regenerate readiness baselines with 0.9.1 before using the readiness drop gate. The bundled corpus was measured with 0.9.0. Readiness placement requires a corpus measured with 0.9.1 under matching conditions.

## 0.9.0 - 2026-11-21

### Added

- `score --sandbox` runs a stdio server on macOS in a disposable directory with writes outside it denied, no inherited credentials, and no network (`--sandbox-network` allows it), and calls every tool, writers included; `--arguments` may name any of them, and the measurement profile records `sandboxed` and `sandbox_network`.
- The standard battery calls a tool whose synthesized arguments failed once more with values other tools returned, such as a listed ID; coverage reports `chained_tools`.
- Catalog conformance defects cost the tool that has one: a description nearly repeating another tool's, a name outside the spec's naming rule, or an input schema root that is not a plain object.
- Catalog measurements count hidden Unicode characters, phrases addressing the model, and references to other tools in each `tools/list` entry (`hidden_characters`, `injection_phrases`, `cross_tool_references`); unscored.
- `--repeats <N>` on `probe` and `score` (action input `repeats`) calls each tool in the standard battery 3 to 100 times; the measurement profile records the count, and an even count's median latency is the mean of the two middle calls.
- `mcpeval fleet --config <PATH>` scores every server in an MCP client config's `mcpServers` object and reports the catalog tokens the set costs a session and tool names more than one server lists; a server with an invalid label is listed by ordinal.
- `mcpeval friction` counts session-path friction in indexed captures: retry storms, corrections, a failed tool followed by a different successful one, and failed calls before the first success; only `ok` and `error` outcomes count, and a session without a recorded call order counts only its calls and successes (`unordered_sessions`).
- `MCPEVAL_HTTP_HEADERS` sends extra credential headers to HTTP servers, one `Name: value` per line, never persisted or printed.
- Protocol checks for HTTP servers: a loopback server must refuse a foreign `Origin` with 403 (`protocol.origin`), and with credentials configured a 401 must carry a `Bearer` challenge and RFC 9728 protected resource metadata naming the endpoint and only usable authorization servers (`protocol.auth-challenge`).

### Changed

- Error honesty gives full credit only to an `isError` result whose text, across every text block, names the offending parameter; JSON-RPC `-32602` (`honesty-protocol-error`) and `isError` text naming no parameter (`honesty-unnamed-parameter`) earn half. `mcpeval serve` and `mcpeval-demo` return schema violations as `isError` results naming the parameter.
- Readiness uses `mcpeval-standard/3`. The readiness corpus is recollected under it from the pinned targets in `data/corpus-targets.json` (13 of 34 targets observed), using evaluator 0.9.0.

## 0.8.0 - 2026-10-20

### Added

- Readiness gates: `probe` and `score` fail under `--min-readiness` or a `--min-area` floor, `diff` fails a drop over `--max-readiness-drop`, `--exclude-latency` compares `readiness.score_without_latency`, and the action takes each as an input.
- Reports record the catalog contract as digests, and `diff --fail-on-breaking` (action input `fail-on-breaking`) fails on a removed tool, a newly required or removed parameter, a read-only tool turned writer, or a removed output schema.
- `--arguments <FILE>` on `score`, `probe`, and `init` supplies working arguments for tools whose inputs no schema implies; the measurement profile records its SHA-256.
- `--format junit` on `probe`, `score`, and `report` writes JUnit XML with the manifest cases, readiness, and each declared floor.
- Action inputs `comment` (one pull-request comment per server, edited in place) and `artifact` (the report, markdown, and SARIF as `mcpeval-<server>`).

### Changed

- `init` calls tools with required parameters using values built from their schema, and names every tool it left without cases and why.
- The readiness corpus is recollected under `mcpeval-standard/2` from the pinned public targets in `data/corpus-targets.json` (13 of 34 targets observed), using evaluator 0.7.1. Readiness placement requires a matching evaluator version and measurement profile.
- SARIF output adds a warning per lost readiness point (`readiness/<reason>`) and an error per readiness floor shortfall (`readiness/floor`).
- The action writes SARIF beside `report-path` instead of `mcpeval.sarif` and pins `upload-sarif` to a commit SHA.

### Fixed

- Cancellation probes support optional cancellation while requiring the session to remain usable; completed tool errors still fail.
- Stdio payload probes accept bounded null-ID protocol errors and require recovery on the same session.
- Error probes recognize `data.retryable` and reject malformed or conflicting retryability hints.
- npm installation retries transient archive download failures.
- The action replaces a preinstalled evaluator when it differs from the explicitly requested version.

## 0.7.1 - 2026-10-12

### Changed

- Documentation has a README front page, an Agent loop over MCP guide, and a CLI reference covering every command and option.

### Fixed

- `mcpeval diff --help` names the `mcpeval.probe-diff/v2` document it emits.

## 0.7.0 - 2026-10-12

### Changed

- `mcpeval serve` refuses `tools/call` arguments that violate a schema-validated
  tool's input schema, and calls naming no listed tool, with JSON-RPC `-32602`,
  naming the failing argument path and the schema rule without echoing argument
  values. Other tool failures return `isError` results.
- `mcpeval serve` describes every evaluation-tool argument and advertises the
  report's top-level contract as the evaluation tools' output schema.

### Fixed

- `mcpeval serve` `list_findings` returns no findings before the first `mcpeval index`.
- The `coverage-call-failed` hint names tool and JSON-RPC errors as well as transport failures.

## 0.6.0 - 2026-10-08

### Added

- Readiness reports and history record measurement profiles covering evaluator
  version, platform, architecture, client capabilities, read-only attestation,
  skip rules, timeout, and repetition count. Reports identify structural
  assessment separately from semantic correctness, which requires a reviewed oracle.
- Corpus targets accept reviewed read-only assessment policies and tool
  exclusions. Collection and replay retain these policies and detect profile
  drift; `--require-deployments` requires prepared deployment locks.

### Changed

- Readiness score deltas and corpus placement require the same standard and
  known, matching measurement profiles. Older reports remain readable without
  inferring missing conditions; the standard/2 scoring policy is unchanged.
- Finding verification binds resolved stdio executables and regular file
  arguments by their bytes, with checks before launch and before recording credit.
  Changed launch artifacts restart the passing streak or prevent new credit.
- Findings tools distinguish unavailable, corrupt, or incomplete index evidence
  from an empty valid index, and report an explicit unavailable-evidence error.
- Readiness-history writes reject invalid measurement profiles before creating
  or extending a journal. Older profile-less readiness records remain supported.
- Call, annotation, and readiness-history writes enforce the same 4 MiB encoded
  record limit as journal readers, including JSON escaping and the newline.
  Oversized records are rejected before creating or extending a journal.
- History indexing reuses content-validated call and annotation checkpoints for
  append-safe journals, with atomic full reconstruction when cached inputs or
  ordering change. `index --rebuild` explicitly reconstructs derived rows.
- Readiness history coordinates readers and writers with journal locks and
  reuses a private, content-validated cache for complete append records. Changed
  inputs rebuild atomically; unavailable caches fall back to a locked scan.
- Share export streams checked records into disk staging instead of retaining
  whole journals in memory. Source and normalized records are limited to 4 MiB;
  staging directories are owner-only on Unix.
- Doctor streams every nested JSONL journal under a shared lock, limits physical
  lines to 4 MiB, and refuses symlinks and unreadable entries instead of skipping
  parts of the redaction sweep.

## 0.5.0

### Added

- Capability-aware `guidance` checks compare server instructions with tool
  catalogs under five client profiles and identify references to tools that
  are unavailable to the selected profile without exporting instruction prose.
- Finding-based `generate` produces class-specific read-only regression cases.
  Semantic findings require a reviewed `--expect` oracle instead of guessing
  intended behavior from captured outcomes.
- Bounded read-only `workflow` probes evaluate 2–32 ordered steps in one fresh
  session, repeated 1–20 times, and stop at the first failed expectation.
- Expectations support nested JSON Pointer assertions through
  `required_result_paths` and `equals_paths`, alongside literal top-level keys.
- Workflow failure guidance identifies the failed call across CLI, JSON,
  Markdown, SARIF, and MCP results, and explains how to check state leakage
  and verify the full sequence after a repair.
- Corpus documentation covers pinned collection, replay, saved evidence checks,
  and CI gating from a repository checkout. It distinguishes private target
  and report artifacts from content-minimized capture journals.
- Dedicated corpus evidence GitHub Action gates on offline integrity and replay
  verdicts, exposes fixed step outputs, and writes a summary without private
  report payloads, labels, or paths.
- Offline corpus evidence checking validates original input identities, report
  bytes, projected scores, and replay verdicts without launching an evaluator
  or server. Invalid evidence has a distinct exit status from a failed replay.
- Optional corpus replay `--out` retains verification JSON and digest-bound
  reports in a private directory, refuses existing outputs, and cleans up
  incomplete bundles on fatal errors. Failed verdicts retain their evidence.
- Versioned corpus verification JSON binds replay outcomes to corpus/target
  bytes, evaluator identity, comparison policy, and report digests.
  `mcpeval schema corpus-verification` prints its published schema.
- Optional corpus service-state checks compare expected digests before and after
  evaluation. Changed or unavailable state prevents observation credit, and
  successful observations retain named state identities for replay.
- Optional prepared corpus deployments bind runtime and dependency-tree bytes.
  Direct launches bypass package resolution; changed bundles lose observation
  credit during collection and replay.
- Provenance corpus v3, pinned collection targets, declared prerequisite checks,
  evaluator/report hashes, and explicit observed, untested, and errored outcomes.
  Deterministic corpus fixtures run in CI; no new public measurements are collected.
- Recorder and event UUIDv4 identities for new captures and probe journals.
  CLI and MCP annotations accept an event ID without legacy session coordinates.
- Shared five-minute and 4096-request budgets for probe, score, verification,
  and scaffold operations across transports and reconnects. Exhaustion leaves
  unfinished cases errored and readiness unmeasured, without verification credit.
- MCP service `ping`, tool safety annotations, and output schemas with
  conforming structured results alongside existing text.
- Four HTTP workers and a sixteen-connection queue keep queries responsive
  during one admitted evaluation; overlapping evaluations are refused.
  Headers and bodies share a five-second request deadline.
- Native MCP `score` and `verify_finding` tools behind `serve --allow-spawn`.
  CLI and MCP finding verification share the same execution and durable
  evidence service; agent verification cannot authorize mutation.

### Changed

- Refresh JSON Schema validation, UUID, and public suffix dependencies.
- Verification state and history live in a durable `lifecycle.db`, separate
  from the rebuildable index. Existing lifecycle rows are imported once;
  finding-ID migrations retain every historical verification.
- Verification streaks bind to the selected case, timeout, sandbox declaration,
  target configuration, and evaluator executable fingerprint. Changed bindings
  restart pass credit; legacy unbound history is retained without contributing
  to new streaks. Verification run IDs prevent duplicate credit.
- Readiness uses `mcpeval-standard/2`. Reliability is scaled by successful-call
  rate; consistently failing and untested tools earn no reliability credit.
  Coverage counts tools with at least one successful call. Reports include
  success, tool-error, RPC-error, rejected-argument, transport-error, and
  untested-tool counts.
- Synthesized arguments are validated against the full input schema before
  tool execution. Output schemas are validated fully on every successful
  repeat and by the manifest probe, including types, nested constraints, and
  local references. External schema retrieval is disabled.
- `share` omits annotation prose by default; `--include-annotation-notes`
  explicitly includes manually reviewed notes. `--force` replaces the
  entire envelope.
- The existing corpus retains its historical `mcpeval-standard/1` label;
  readiness comparisons with the new standard are omitted.

### Fixed

- Incomplete tool discovery cannot scaffold a manifest, produce readiness,
  execute ordinary probe cases, or add verification credit. Failed later
  pages and continuation beyond the 20-page limit are errors; pagination
  probes remain available to diagnose the broken listing.
- Active evaluation rejects non-object tool results and non-boolean `isError`
  flags as transport errors, without inventing successful outcomes. Passive
  capture retains unknown outcomes without exporting malformed payloads.
- False-success verification requires a result assertion or expected error
  in an instruction-fidelity case or workflow step. Success-only expectations
  and unrelated probes cannot close semantic findings.
- Annotated successful calls can promote false-success findings. Finding
  identity and verification history remain distinct from ordinary error groups.
- Corpus collection and replay reject missing, empty, or incorrectly typed
  source/platform metadata and non-string standards under the existing v3
  contract. Zero-observation candidates remain valid collection artifacts.
- Failure windows cannot cross recorder captures or legacy server boundaries.
  Ambiguous legacy sequences produce no windows, and ambiguous annotations
  cannot affect finding classification. Identical modern event replays count
  once; conflicting identities reject the rebuild and retain the prior index.
- Stdio evaluation bounds frames, incoming queues, and retained notifications;
  pipe writes time out when a server stops reading. Interleaved messages do not
  restart response deadlines, and shutdown cancels and joins both I/O pumps.
- Input synthesis uses byte and node budgets before allocating strings,
  arrays, or schema-supplied defaults.
- `share` scans the exact exported snapshots, including nested JSONL files,
  rejects symlinks and overlapping output paths, and preserves an existing
  envelope when preparation fails.
- Wrongly typed structured output fails with `output-schema-invalid-result`
  instead of passing a field-presence check.

### Removed

- The GitHub Pages documentation site. Documentation is published at
  https://cavi-ai.xyz/docs/mcp-eval/ from each release's docs archive.

## 0.4.0 - 2026-10-01

### Changed

- `readiness` is an absolute score under `mcpeval-standard/1`: after the
  manifest's cases, a read-only standard battery scores the server's whole
  catalog on fixed curves (protocol, catalog, context, error honesty,
  reliability, coverage). Surface it cannot test counts against the score.
  The manifest is the gate: it alone sets `passed` and the exit code.
- Probe reports are `mcpeval.probe-report/v2` (`gate`, `readiness` with
  areas and lost checks, `readiness_error`); diffs are
  `mcpeval.probe-diff/v2`. `report` and `diff` still read v1 documents.
- `diff` marks readiness not comparable across standards or against a v1
  document; `trends` compares scores only within one standard.
- The shipped corpus is `mcpeval.readiness-corpus/v2`: readiness scores and
  area scores from `mcpeval score` under `mcpeval-standard/1`. Text and
  markdown reports (`probe` and `score`) place a readiness score among it
  only when the corpus names the report's standard; v1 corpora are not
  read. `scripts/corpus/collect.sh` and `scripts/corpus/verify.mjs` run
  every server with no Kubernetes context and no Docker daemon.
  `verify.mjs` fails when any area other than reliability moves, or
  reliability moves by more than 10 (one latency band on every tool), and
  runs only on the platform the corpus records.
- The `corpus-drift` workflow is removed: re-scoring live public servers is
  not a deterministic CI gate. Run `scripts/corpus/verify.mjs` before a
  release.
- README and installation docs list the Homebrew, npm, and Cargo install
  commands, and the quickstart runs the installed `mcpeval` and
  `mcpeval-demo` instead of `./target/release` paths.

### Added

- `mcpeval score` runs the standard battery without a manifest.
- `probe --gate-only` and `compare --gate-only` skip the standard battery;
  `probe --confirm-read-only` and `score --confirm-read-only` attest
  unannotated tools as read-only for it.
- `mcpeval-demo --broken flaky`: `read_counter` fails every second call.
- Readiness catalog area: per tool, a description of at least 40
  characters, described and typed input properties, declared
  `readOnlyHint` (and `destructiveHint` on writers), and a declared
  `outputSchema`.
- `mcpeval-demo --broken undescribed`: 20-character descriptions and
  undescribed input properties.
- Text and markdown reports print each lost check's hint once per reason.
- Readiness protocol area: unknown methods answer -32601, `ping` answers,
  unknown tools are refused, `tools/list` pages cleanly, declared
  resources and prompts list cleanly, and version negotiation holds.
- `mcpeval-demo --broken unknown-method`: unknown methods answer a result.
  The clean demo answers `ping` and unknown methods with -32601.
- Readiness error-honesty area: a read-only tool called with arguments
  that violate its input schema must refuse them with -32602 or an
  `isError` result that says why, and the session must answer the next
  request.
- `mcpeval-demo` refuses arguments of the wrong type with -32602;
  `--broken lying-errors` accepts them.
- The standard battery synthesizes arguments from each read-only tool's
  input schema, so tools with required parameters are exercised; a
  required string with only a `pattern` scores `coverage-unsynthesizable`.
- `probe --skip-tool` and `score --skip-tool` keep a tool uncalled; a
  skipped tool the battery would have called scores 0 for reliability and
  error honesty, and any skip scores contention and payload 0, so skipping
  never raises the score.

### Fixed

- `probe` and `init` read every `tools/list` page (up to 20), as the
  standard battery does: a manifest may name a tool listed after the first
  page instead of exiting 2, `init` scaffolds tools from every page, and
  `discovery-cost` and `token-cost` measure the whole catalog. A page after
  the first that fails ends the catalog; `pagination` reports it.
- `protocol-negotiation` no longer fails a server that answers the
  supported version with an older version it supports.
- `payload-bounds` and `contention` decline requests a tool sends before
  it answers, instead of failing the case; `contention`'s second client
  finds a tool listed on a later `tools/list` page.
- `mcpeval-demo` tracks replies to its mid-call sampling and elicitation
  requests under every `--broken` aspect. Under the other aspects the reply
  was answered as a new request and broke the next call.
- The npm package installs `mcpeval-demo` next to `mcpeval`. It
  previously extracted only `mcpeval` from the release archive, so the
  quickstart's demo server was missing on npm installs.
- `mcpeval share` exits 1 when the redaction sweep flags a file, per the
  exit-code contract for gates. It previously exited 3.

## 0.3.0 - 2026-09-23

### Security

- `mcpeval serve` validates every request: `Host` must name loopback
  (403, or 400 when missing or repeated), an `Origin` must be loopback
  (403), and `Content-Type` must be `application/json` (415). Previously
  a web page could POST to the loopback endpoint cross-origin, or through
  DNS rebinding, and have `run_probe` launch an arbitrary command.
- `run_probe` and `scaffold` launch the server process an agent names, so
  `serve` lists and runs them only with the new `--allow-spawn` flag.
  Agent-loop setups that use them must add the flag.
- `mcpeval shim-http` validates every request before forwarding it, with
  the same checks as `serve`: `Host` must name loopback (403, or 400 when
  missing or repeated), an `Origin` must be loopback (403), and a POST's
  `Content-Type` must be `application/json` (415). Previously it
  forwarded any request, its `Origin` included, to the upstream server.

### Added

- `mcpeval findings --format json` and `serve`'s finding tools carry
  `retryable`: `true` when every failure of the group was retryable,
  `false` when none was, `null` when mixed or unreported.
- GitHub Action outputs `passed`, `readiness`, `report`, `exit-code`,
  `diff-exit-code`, and `sarif`.
- The GitHub Action renders the report as markdown into the job summary.
- GitHub Action `baseline` input runs `mcpeval diff --fail-on-regression`
  against a committed report (`fail-on-change: 'true'` adds
  `--fail-on-change`) and appends the diff to the job summary; the step
  fails with the diff's exit code when the probe passed.
- GitHub Action `sarif: 'true'` renders `mcpeval.sarif` and uploads it
  through `github/codeql-action/upload-sarif@v4`, also when the probe fails.
- GitHub Action `report-path` input sets where the JSON report is written
  (default `mcpeval.report.json`).
- `mcpeval init --tool <NAME>` (repeatable) restricts the candidates to the
  named tools; a name the catalog lacks, or one init cannot call (annotated
  as a writer, required arguments, or unattested), exits 2.
- `mcpeval init --dry-run` prints each catalog tool's decision; it calls no
  tool, writes no file, and skips the `--output` existence check.
- `mcpeval.probe-report/v1` gains optional fields: `generator` (name and
  version), `manifest_sha256` (SHA-256 of the manifest bytes the run
  parsed), and per case `tool`, `hint` (the remediation for its reason), and
  `detail` (the declared bound a bound-based failure exceeded, with its
  limit and the observed value).
- Published JSON Schemas for the report and diff documents:
  `docs/mcp-eval.probe-report.schema.json` and
  `docs/mcp-eval.probe-diff.schema.json`, printed by `mcpeval schema report`
  and `mcpeval schema diff` (`mcpeval schema` still prints the manifest
  schema).
- Manifest `timeout_ms` (100 to 600000): how long each request waits for
  its response, over stdio and HTTP.
- `completion` probe: for a server declaring the `completions` capability,
  one `completion/complete` request for the manifest's reference
  (`ref_type`/`ref_uri`) and argument must answer a well-formed completion
  — `completion.values`, an array of strings — within `max_values`
  (1..=100). A structured error naming the argument is
  `completion-argument-unknown` (the completion surface out of sync with
  the prompt's own declarations); a malformed envelope is
  `completion-invalid-request`; more than `max_values` is
  `completion-value-flood`; a transport failure is
  `completion-stalled-request`. Undeclared support passes trivially.
  Scores under the contract category. The demo server gained a
  `--broken completion` personality (non-string completion values) and
  its `welcome` prompt now declares a `language` argument served by
  `completion/complete`. Manifest JSON schema, remediation hints, and
  official docs cover the probe.
- Corpus drift check: `node scripts/corpus/verify.mjs` re-probes every
  observation in `data/readiness-corpus.json` with the current binary and
  exits non-zero on any score that moved; a `corpus-drift` workflow runs it
  weekly and on pull requests touching the corpus or the probe battery, so
  "reproducible by anyone" stays an enforced property rather than a claim.
  Agreement tests pin the drift check's launch commands to the collector's
  arrays.
- Corpus grew from 19 to 33 observations: `data/readiness-corpus.json` now
  holds 33 public servers collected with `scripts/corpus/collect.sh` —
  fifteen additional credential-free servers across the npm and uvx
  ecosystems (airbnb, sqlite, docker, mermaid, terraform, tavily, ollama,
  calculator, wikipedia, searxng, git, arxiv), minus `mcp-atlassian`, which
  lists no tools without credentials. Every prior observation reproduced
  byte-identically on re-run; every observation now carries catalog
  measurements.
- `mcpeval.readiness-corpus/v1` gains optional fields: top-level
  `battery` (the probe kinds every observation was scored on; defaults to
  `discovery-cost`, `token-cost`, `pagination`, `surface-listing`; an empty
  list is rejected) and per observation `tool_count` and `catalog_tokens`.
  `scripts/corpus/collect.sh` keeps each server's JSON report and writes all
  three; `scripts/corpus/verify.mjs` still compares scores only. An agreement
  test pins the collector's battery to the drift check's manifest.
- Catalog placement line in text and markdown reports when the corpus
  carries `catalog_tokens` and the report has a token-cost measurement:
  `catalog: 566 tokens over 12 tools, lighter than 23 of 33 observed
  servers (median 1186 tokens)`.
- Findings carry `class` (`unstable-error-code`, `false-success`,
  `blocked-optimal-path`, `recovers-on-retry`, `retry-did-not-recover`,
  `recurring-error`), a one-line `hint`, and `err_codes` (every distinct
  code, sorted). `findings --format agent` adds `class=` and a `hint:`
  line, and `codes=[…]` on the cause line when there are several; `md`
  adds `Class`, `Hint`, and `Error codes`; `export-issues` adds a
  `Diagnosis` section; `serve`'s `list_findings` adds `class=` and
  `get_finding` adds the hint.
- `mcpeval findings` with no promoted findings prints `no promoted
  findings; run mcpeval promote --threshold 0 to see every issue` to
  stderr and exits 0.

### Changed

- `mcpeval --help` orders subcommands battery-first (`init`, `probe`,
  `report`, `diff`, `compare`, `explain`, `schema`, `trends`, `serve`),
  then capture (`shim`, `shim-http`, `index`, `promote`, `findings`,
  `generate`, `verify`, `export-issues`, `annotate`), then hygiene
  (`doctor`, `share`), and prints a `Start here:` block with the
  `init` → `probe` → `shim` path. The top-level `about` line now names
  both the CI probe battery and friction capture, instead of capture
  alone.
- The GitHub Action installs the release archive pinned by its
  `distribution/release.json` for the runner's platform, verifying the
  `.sha256` companion's digest and file name, the pinned SHA-256, and the
  size, instead of running `cargo install mcpeval`. `version` installs
  another release, verified against that release's own `release.json`. A
  preinstalled `mcpeval` is still used as is.
- The GitHub Action passes every input to its scripts through environment
  variables; no input is interpolated into shell code.
- The GitHub Action's `command` input accepts a JSON array of strings for
  arguments that contain spaces; any other value is split on whitespace
  without quoting. Setting both or neither of `command` and `url` exits 2.
- The GitHub Action writes the rendered markdown report (and the baseline
  diff, when `baseline` is set) to a `markdown` output path next to the
  JSON report, instead of only the job summary.
- The GitHub Action's `baseline` and `sarif` inputs need `mcpeval` 0.3.0
  or later (`diff` and `report --manifest`); the pinned release moves
  when `distribution/release.json` is updated at release time. On an
  older `mcpeval`, the step now fails fast with a usage error naming the
  installed version instead of a bare usage error from the probe.
- `mcpeval init` and `serve`'s `scaffold` tool also scaffold
  `pagination`, `protocol-negotiation`, and `surface-listing` (when
  `resources` or `prompts` are declared); with `--confirm-read-only`, each
  tool that answers `{}` also gets `degradation-over-n`, `latency-budget`,
  and `output-schema` (when declared), plus one `contention` and one
  `payload-bounds` case. The summary line reports the case count per probe
  kind instead of the schema-guessability count. Non-identifier tool names
  fall back to `case-<kind>-<n>` ids (`case-schema-guessability-<n>`, was
  `case-schema-<n>`).
- `mcpeval init` and `serve`'s `scaffold` tool never call or scaffold a
  tool annotated `destructiveHint: true` or `readOnlyHint: false`, with or
  without `--confirm-read-only`.
- Without `--confirm-read-only`, `init` scaffolds per-tool cases for
  zero-required tools annotated `readOnlyHint: true`.
- `--confirm-read-only` adds the unannotated zero-required tools to the
  candidates.
- The `init` summary line appends the number of tools skipped by
  annotations.
- `mcpeval-demo` annotates `readOnlyHint: true` on its read tools,
  `destructiveHint: true` on `break_session`, and `readOnlyHint: false` on
  `recover_session`; its catalog measures 2262 bytes and 566 estimated
  tokens (was 1802 and 451).
- `mcpeval-demo`'s `slow_read` description states its 400 ms delay (was
  200 ms).
- `mcpeval diff` reports a case that fails in both documents for different
  reasons as `changed` (text `CHANGED <old> → <new>`, JSON verdict
  `changed`, summary count `changed`) instead of `unchanged`. The new
  `--fail-on-change` flag exits non-zero on any changed case;
  `--fail-on-regression` is unchanged.
- `mcpeval diff` refuses two documents that name different servers.
- SARIF results carry a location: the manifest file (relative to the
  working directory) and the failing case's line. Each run declares
  `automationDetails.id` `mcpeval/<server>/`, and the
  `mcpevalCaseId` fingerprint is now `<server>/<case id>`, so existing
  code-scanning alerts re-key once. `mcpeval report` gained `--manifest`
  (default `mcp-eval.manifest.json`) to locate results.
- Exit codes follow one contract: 0 pass, 1 a failed probe or a fired
  gate, 2 a usage error (arguments, manifest, or input document), 3 an
  evaluation that could not complete. Failures other than usage errors
  previously exited 1, the same as a red verdict.
- A case that times out, loses its server, or breaks the protocol no
  longer aborts the run: it is reported with the new
  `transport-timeout`, `transport-closed`, or `transport-error` reason,
  the next case starts on a fresh connection, and `probe`, `report`,
  `verify`, and `compare` emit their output and exit 3. `verify` leaves
  the finding's lifecycle unchanged and full-battery runs record no
  trend point for such a run.
- The text and markdown readiness line no longer carries
  `beats N% of observed servers; corpus median M`. A separate corpus line
  scores only the report's cases of the corpus battery and counts the
  observed servers that score is above, tied with, and below
  (`corpus battery (discovery-cost, token-cost, pagination,
  surface-listing): 100/100, above 1, tied with 32, below 0 of 33 observed
  servers`); a report with no case of the battery prints none.
- The text `--price-per-mtok` cost line also appears when the token-cost
  case failed its budget, as the markdown report's already did.
- A missing manifest prints `manifest <path> not found; run mcpeval init
  to scaffold one` (exit 2); other read errors name the path.
- A server command that cannot start prints `spawning MCP server
  <program>`; arguments are not printed.
- Per-case manifest validation errors start with `probe case <id>:`.
- `mcpeval explain <unknown>` lists reasons that contain the text or share
  its first hyphenated segment (`did you mean: …`); exit 2 either way.
- Text reports append `bound=<field> limit=<n> observed=<n>` to a failing
  case that exceeded a manifest bound; the markdown case table gains a
  `Bound` column (`<field> <observed> > <limit>`). A
  `token-budget-exceeded` case also lists its three heaviest tools
  (`heaviest: <tool> <tokens>, …`) in text and under *Remediation*.
  `mcpeval report` restores the bound from the JSON document.
- Trend points record `manifest_sha256`. `mcpeval trends` prints a score
  delta only between runs of the same manifest, `manifest changed`
  otherwise, and `manifest=<first 8 hex>` per run; history lines without
  the field still load. `serve`'s `get_readiness_trends` follows the same
  rule, returns its points as `structuredContent`, and lists them oldest
  first.
- `mcpeval promote` groups failures by server, tool, and template
  identifier; the error code is no longer part of the key, so one template
  returned with several codes is one issue.
- Finding IDs no longer include the error code. The next `mcpeval promote`
  moves the most recently updated lifecycle row for the same server, tool,
  and template, with its probe history, to the new ID and drops the rest.
- Promotion counts only `kind: real` calls and failures; `mcpeval probe`
  calls no longer create issues or inflate call counts.
- `mcpeval promote` appends why issues were not promoted:
  `promoted 0 of 2 issues (1 seen in one session only, 1 below threshold
  0.800000)`; zero counts are omitted.
- `mcpeval generate` writes a `degradation-over-n` case whose
  `max_attempts` is sized from the finding's observed failure rate to
  catch the defect with 95% probability (3 for a deterministic error, up
  to 100; was always 3), so the probe passes once the call succeeds. It
  prints `probe=<kind> max_attempts=<n>` after the probe ID.
- `mcpeval generate` accepts findings with non-empty shaped arguments
  (was refused with `finding arguments must be exactly {}`): enum
  members, numbers, booleans, and nulls are kept, strings and UUIDs
  become placeholders, arrays become `[]`, and each placeholder is
  printed as `fill: <path> (<shape>)`.
- A red `mcpeval verify` appends `reason=<reason>` to its line and
  prints the remediation hint on the next line.


- `record_annotation` MCP tool on `mcpeval serve`: the write-side agent
  tool. Records an agent-authored observation about a captured call,
  identified by `(session, seq)`, through the identical build → validate →
  `append_annotation` path the `mcpeval annotate` command uses — fixed
  kind set, 240-character bounded control-character-free note, session
  hashed before persistence. The agent loop is now fully native: scaffold,
  probe, read verdicts, record observations, re-run.
- `mcpeval diff <BASELINE> <CURRENT>`: native baseline gating. Compares two
  committed `mcpeval.probe-report/v1` documents, matches cases by id and
  probe kind, and classifies every case as regressed, fixed, or unchanged.
  `--fail-on-regression` exits non-zero only for regressions — fixes and
  manifest growth (removed/added cases) are informational. Readiness
  movement is printed alongside per-case measurement movement (catalog
  tokens, slowest latency). `--format json` emits a deterministic,
  versioned `mcpeval.probe-diff/v1` document; `--format markdown` renders a
  pull-request-ready movement table; either path accepts `-` for stdin.

### Fixed

- HTTP endpoints on the IPv6 loopback address, such as
  `http://[::1]:8080/mcp`, count as local and no longer require
  `--allow-remote-http`.
- `docs/mcp-eval/source/pages/reference/evaluation-dimensions.md` said
  the CLI exposes nine supplemental probes; it exposes fourteen, all
  already documented there.
- `mcpeval-demo --broken slow` behaved like the clean demo; under it
  `slow_read` now sleeps 2000 ms.
- `mcpeval-demo --broken <unknown>` served the clean personality; it now
  prints `unknown aspect <x>; expected one of: …` and exits 2.
  `mcpeval-demo --help` (`-h`) prints the usage line and every aspect and
  exits 0.
- `--probe` rejected `protocol-negotiation`, `sampling`, `elicitation`,
  and `resource-subscription`; it now accepts every probe kind.
- A `latency-budget` call slower than the transport timeout (30 s over
  stdio, 5 s over HTTP) aborted the run instead of failing the budget;
  its calls now wait `max_latency_ms` plus the timeout.
- `mcpeval explain` omitted the four `completion-*` reasons.
- `mcpeval diff` paired a token measurement present on one side only
  with itself and reported no movement; the catalog movement is now
  reported only when both documents carry it.
- `mcpeval serve` bounded each header line by the header budget minus
  the body's `Content-Length`, so a body of 16 KiB or more followed by
  any further header was refused with 400 before it was read. The limit
  now counts header bytes only, as the capture proxy does.

## 0.2.0 - 2026-09-10

### Added

- Four 2025-06-18 spec-surface probes:
  `protocol-negotiation` (a fresh handshake with the supported version is
  echoed, an unknown date-shaped version is answered with a date-shaped
  non-echoed version, and the claimed version is itself echoable on a
  third handshake),
  `sampling` (a tool call under a client `sampling` capability; the server's
  `sampling/createMessage` sub-requests are answered with a stub sample,
  bounded by `max_requests`),
  `elicitation` (same shape for `elicitation/create`, answered with the
  manifest's `respond` action), and
  `resource-subscription` (for a server declaring `resources.subscribe`:
  read, subscribe, trigger, and require `notifications/resources/updated`
  within `max_wait_seconds`, then unsubscribe cleanly; undeclared support
  passes trivially). Negotiation, sampling, and elicitation score under the
  contract category; resource-subscription under reliability. The demo
  server gained `--broken negotiation`, `--broken sampling`,
  `--broken elicitation`, and `--broken subscription` personalities and
  `sampled_read`, `elicited_read`, and `publish_status` tools.
- `cancellation` probe: issues a read-only call, cancels it with
  `notifications/cancelled`, and requires the server to acknowledge the
  cancellation — silence for the cancelled request id within `grace_seconds`
  or the structured "Request cancelled" error (-32800) that production
  servers return; preflight confirms the tool succeeds uncancelled. Works on
  stdio and Streamable HTTP (the call POST runs on its own connection with
  `grace_seconds` as its timeout, so the cancellation lands mid-flight). The
  demo server gained a `--broken cancellation` aspect that drops the
  notification, and its slow tool now honors cancellation through a
  dedicated stdin reader thread.
- `mcpeval compare` accepts one stdio command after `--` as an additional
  comparison column labeled `stdio`, alongside `--endpoint` HTTP targets;
  two or more targets are required.
- State of MCP servers guide: the readiness corpus
  (`data/readiness-corpus.json`) holds 19 public servers collected with
  `scripts/corpus/collect.sh`, and the distribution is published with its
  method notes.
- npm package `@cavi-ai/mcp-eval` and Homebrew formula `Formula/mcpeval.rb`,
  both pinned to the v0.1.0 release archives and SHA-256 digests recorded in
  `distribution/release.json`; the npm installer verifies the checksum
  companion, the pinned archive size, and the SHA-256 before extracting the
  binary.
- CI: distribution contract check, `npm install` end-to-end on Linux and
  Windows, and Homebrew audit, install, and test on macOS.

### Changed

- npm publication uses trusted publishing (OIDC) with provenance; no npm
  token is stored in the repository.

## 0.1.0 - 2026-08-30

### Added

- Stdio MCP shim with privacy-preserving call capture.
- JSONL store, SQLite index, annotations, issue promotion, and findings reports.
- Deterministic `degradation-over-n` and `instruction-fidelity` probes.
- Strict `mcp-eval.manifest.json` validation and explicit sandbox authorization
  for mutating probes.
- Clean and broken fixture-server integration coverage.
- Stable privacy-safe finding IDs and persistent finding lifecycle state.
- Targeted `verify` runs with three-consecutive-green closure, automatic
  regression reopening, and append-only probe history.
- Deterministic `discovery-cost` and `schema-guessability` probes with bounded,
  privacy-safe measurements.
- Deterministic `error-honesty` and `state-recovery` probes with bounded retries,
  fixed failure reasons, and clean/broken fixture coverage.
- Two-client `contention` probes with synchronized execution and sanitized records
  for both calls.
- Streamable HTTP probe transport with JSON and SSE responses, session propagation,
  bounded I/O, and loopback-first endpoint policy.
- Loopback-only Streamable HTTP capture proxy with bounded forwarding and the existing
  privacy-safe call-record boundary.
- Read-only, sandbox-free manifest generation for eligible promoted findings, with
  explicit operator attestation and output overwrite authorization.
- Deterministic `token-cost` probe with total and per-tool token budgets from a
  model-independent estimator over each tool's `tools/list` entry.
- `mcpeval probe --format json`: versioned, deterministic
  `mcpeval.probe-report/v1` report for CI artifacts and committed baselines.
- `mcpeval init`: scaffolds a strict starter manifest from a live server's
  `tools/list` catalog, deriving discovery/token budgets from measured sizes
  and smoke-testing each candidate tool with a naive read-only call before
  declaring it; refuses to overwrite an existing manifest without `--force`.
- `mcpeval schema`: prints the embedded draft-2020-12 JSON Schema for
  `mcp-eval.manifest.json` for editor validation.
- Readiness score (0-100): deterministic, privacy-safe composite over four
  weighted categories, included additively in `mcpeval.probe-report/v1` and
  rendered by the text and markdown report formats. Partial manifests score
  only on the categories they declare.
- `mcpeval probe --format markdown`: pull-request-ready report with a
  per-category breakdown, readiness score, and a static shields.io badge URL.
- `latency-budget` probe: read-only calls against a declared millisecond
  budget with the slowest observed latency reported and a fixed
  `latency-budget-exceeded` failure reason.
- `pagination` probe: cursor-driven `tools/list` traversal with entry
  validation, duplicate-tool detection across pages, and a stalled-cursor
  bound; servers that do not paginate pass trivially.
- `mcpeval compare`: run one manifest against several Streamable HTTP
  endpoints and render a side-by-side verdict and readiness grid in text,
  markdown, or JSON; informational by design and never gates.
- `mcpeval export-issues`: one GitHub-issue-ready markdown file per promoted
  finding with severity labels, evidence, shape-level repro, and the
  `generate`/`verify` next steps.
- `mcpeval trends` and readiness-score history: full-battery probe runs append
  content-free score records to `<MCPEVAL_HOME>/store/probes/history.jsonl`.
- `mcpeval serve`: loopback-only Streamable HTTP MCP server exposing
  `list_findings`, `get_finding`, and `get_readiness_trends` so coding agents
  can query their own findings natively; serves only share-safe content.
- Composite GitHub Action (`action.yml`) and a CI gating guide
  ([continuous integration](docs/mcp-eval/source/pages/guides/continuous-integration.md)) covering baseline diffs and readiness badges.
- `mcpeval-demo`, a bundled MCP stdio server with a clean personality and
  `--broken <aspect>` personalities (`schema`, `fidelity`, `unstable-errors`,
  `bloated`, `duplicate-page`, `stalled-cursor`, `slow`) that reproduce each
  probe's fixed failure reason for zero-infrastructure onboarding.
- `payload-bounds` probe: injects one exact-size argument to verify the server
  never crashes or hangs under load; a clean structured rejection is honest
  bounded behavior unless `expect_handled` asserts the size must be handled.
- `surface-listing` probe: envelope-shape and cursor-bound checks over declared
  `resources`/`prompts` surfaces; undeclared surfaces pass trivially.
- `output-schema` probe: tools declaring `outputSchema` must return
  `structuredContent` covering the schema's required fields.
- Demo aspects `surface` and `output-schema` exercising the new probes, and a
  `report_weather` tool with structured output.
- Readiness categories rebalanced for the deeper battery: discovery 0.25,
  reliability 0.35, contract 0.30, concurrency 0.10.
- Remediation hints: every fixed failure reason maps to a concrete server-side
  fix, printed under failing cases in text output (suppress with `--brief`),
  rendered in the markdown report under *Remediation*, and documented
  standalone via the new `mcpeval explain <reason>` command.
- Calibrated readiness scores: a checked-in corpus of observations from
  popular public MCP servers (`data/readiness-corpus.json`, refreshed by
  `scripts/corpus/collect.sh`) places every score in the observed
  distribution — percentile and corpus median appear in text and markdown
  reports; a private override at `<MCPEVAL_HOME>/corpus.json` wins.
- Agent-loop tools on the `mcpeval serve` surface: `run_probe` executes the
  deterministic battery with an inline manifest against any targeted server
  and returns the full versioned report plus remediation hints (mutation is
  never authorized through this surface), and `scaffold` derives a starter
  manifest from a live catalog in memory. The scaffold → probe → fix →
  re-run loop now runs natively inside the agent's own MCP protocol.
- Session-cost interpretation: `probe --price-per-mtok <USD>` translates the
  measured catalog tokens into cost per session and per 1,000 sessions in
  text and markdown reports; the JSON report stays price-free so committed
  baselines remain deterministic.
- `mcpeval share --dir <DIR>`: packages the share-safe envelope
  mechanically — store records plus a SHARE.md manifest of contents and
  exclusions, produced only after a clean redaction sweep, with loud
  warnings when annotation notes need review. The salt, index databases,
  and manifests are never copied.
- `probe --format sarif`: SARIF 2.1.0 output for GitHub code scanning; one
  result per failing case with the fixed reason and remediation hint as the
  message, deterministic and derived only from the sanitized report.
- `mcpeval report <document>`: re-render a committed
  `mcpeval.probe-report/v1` document (baseline or CI artifact) as text,
  markdown, or SARIF without re-running any server; a failing document
  exits non-zero so rendered reports can gate in their own right.
- `mcpeval serve --print-config`: emits a ready-to-paste MCP client config
  snippet for the agent-loop endpoint.
- Action self-test workflow: the repository consumes its own composite
  action on every push (clean demo passes; a broken demo must fail the
  action), exercising the distribution channel itself.
- Stdio client interoperability hardening from dogfooding against the official
  reference server: stdout banners and unsolicited notifications no longer
  abort a session, while mismatched response ids still fail fast; a server
  that never answers times out instead of echoing prose.

### Security

- Probe calls remain read-only by default and use the existing sanitized
  persistence boundary.
- Unprobeable findings are capped at medium severity, and verification validates
  the finding/case/tool relationship before launching a server process.
