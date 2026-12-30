# State of MCP servers

This page reports popular public MCP servers scored with mcpeval's read-only
standard battery (`mcpeval score`) under readiness standard
`mcpeval-standard/3`. The corpus behind it, `data/readiness-corpus.json`, was
collected with MCP Eval 0.11.0 on Linux arm64 from `data/corpus-targets.json`.
It records the evaluator, the target file's SHA-256, and each target's
package, version, and outcome.

## The corpus

The target file pins 34 servers from the npm and uvx ecosystems: the
reference servers plus widely used community servers. Each server ran in an
isolated home without credentials, a Kubernetes context, or access to a Docker
daemon. The corpus holds **13 public MCP servers** whose tools the battery
called and records the outcome for every other target.

| Outcome | Targets |
| --- | --- |
| Observed | 13 |
| Untested: no tool calls | 20 |
| Evaluation failed (`mcp-atlassian`) | 1 |

| Observation | Count |
| --- | --- |
| Readiness 100/100 | 0 |
| Readiness below 100 | 13 |
| Median readiness | 75 |

| Server | Readiness | Protocol | Catalog | Context | Error honesty | Reliability | Coverage | Tools | Catalog tokens |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `memory` | 97 | 100 | 89 | 92 | 100 | 100 | 100 | 9 | 2699 |
| `wikipedia-uvx` | 97 | 100 | 85 | 100 | 100 | 98 | 100 | 8 | 952 |
| `fetch` | 94 | 100 | 80 | 100 | 100 | 92 | 100 | 1 | 263 |
| `everything` | 93 | 100 | 74 | 94 | 100 | 97 | 100 | 16 | 2536 |
| `filesystem` | 82 | 100 | 82 | 89 | 100 | 65 | 60 | 14 | 3139 |
| `context7` | 81 | 100 | 80 | 95 | 100 | 65 | 50 | 2 | 1305 |
| `searxng` | 75 | 100 | 80 | 93 | 63 | 67 | 50 | 4 | 1745 |
| `desktop-commander` | 73 | 100 | 64 | 37 | 62 | 87 | 85 | 25 | 14040 |
| `arxiv` | 70 | 83 | 76 | 80 | 91 | 48 | 45 | 19 | 4463 |
| `notion` | 66 | 100 | 64 | 32 | 0 | 90 | 100 | 24 | 19057 |
| `time` | 61 | 100 | 80 | 100 | 100 | 0 | 0 | 2 | 485 |
| `git` | 56 | 100 | 54 | 100 | 100 | 0 | 0 | 12 | 1287 |
| `kubernetes` | 45 | 100 | 62 | 65 | 17 | 18 | 10 | 23 | 5965 |

Observed readiness ranges from 45 to 97.

## What the data says

**Schema-generated arguments can fail.** The battery recorded no successful
tool calls for `time` or `git`. `filesystem` returned 12 tool errors and
`arxiv` returned 18. For tools that need a real path or ID, pass working
values with `--arguments`. See [Readiness reporting](readiness-reporting.md).

**Eight servers score 100 for error honesty.** Readiness awards full credit
when a schema-violating call returns an `isError` result naming the offending
parameter. `notion` scores 0 in this area despite full coverage.

**Catalog sizes vary widely.** The corpus median is 2,536 estimated tokens. The
`fetch` catalog is 263 tokens for one tool. `notion` lists 24 tools across
19,057 tokens, and `desktop-commander` lists 25 across 14,040 tokens. At $3
per million input tokens, the `notion` catalog costs about $0.057 per session
before any tool calls.

**Twelve observed servers score 100 on protocol checks.** `arxiv` scores 83.

## Collect the corpus

The corpus is collected from a reviewed repository checkout with the release
binary built at that checkout:

```sh
cargo build --release --locked --bins
scripts/corpus/collect.sh --targets data/corpus-targets.json \
  --out /absolute/private/corpus.json
```

A new readiness standard recollects the corpus: the repository's tests require
`data/readiness-corpus.json` to name the standard the build scores under and
the SHA-256 of `data/corpus-targets.json`. Follow
[Corpus collection and replay](corpus-replay.md) for prerequisites, minimum
observation counts, saved evidence, offline checks, and CI consumption.

Text and markdown reports place a readiness score among the observed servers
when it was scored under the same standard and measurement profile:

```text
  standard corpus (mcpeval-standard/3): above 9, tied 0, below 4 of 13 observed servers
```

## Method notes

- The standard battery is read-only: it calls only tools annotated
  `readOnlyHint: true` (never `readOnlyHint: false` or `destructiveHint: true`),
  with arguments synthesized from each tool's input schema, plus one
  schema-violating call per judged tool, protocol requests, and the paged
  listings. Unannotated tools count as unexercised. The readiness-reporting
  guide lists every area and check.
- Servers that need credentials or backing services ran without them, so their
  tools may answer with errors.
- Every server runs with an empty kubeconfig, an unreachable Docker host, and
  its own empty home directory, so no call reaches a real cluster, container
  daemon, or user configuration.
- Latency bands depend on the machine and network, and some servers describe
  their tools per operating system, so the corpus records the platform it was
  collected on.
- Exact package pins do not lock transitive dependencies or backing-service
  state. Score differences between collections do not establish their cause.
