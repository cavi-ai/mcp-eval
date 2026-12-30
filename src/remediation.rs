//! Curated remediation guidance for fixed failure reasons.
//!
//! A red gate that only names a label is a diagnosis without a
//! prescription. Every reason maps to one concrete fix the operator can
//! apply without reading the source. Hints describe *server-side* fixes;
//! they never assume the probe was wrong.

use crate::probe::FailureReason;

/// One-line prescription for a failing case.
pub fn hint(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::UnexpectedOutcome => {
            "the call returned the opposite outcome of the expectation; check the \
             tool's contract — a read-only call must succeed for `outcome: ok` and \
             must report an error through a JSON-RPC error or a tool result with \
             `isError: true` for `outcome: error`"
        }
        FailureReason::MissingField => {
            "the response is missing a machine-readable field the manifest declared; \
             return `required_result_fields` at their literal top-level keys and \
             `required_result_paths` at their declared JSON Pointer locations"
        }
        FailureReason::ValueMismatch => {
            "a result field returned a different value than declared; align the \
             tool's actual output with the manifest's `equals` and `equals_paths` expectations or fix \
             the tool — do not loosen the expectation to make the gate green"
        }
        FailureReason::ErrorCodeMismatch => {
            "the structured error returned a different numeric code than declared; \
             pick one stable code for each failure class and return exactly that \
             code every time"
        }
        FailureReason::DiscoveryLimitExceeded => {
            "the catalog grew past the declared bounds; merge overlapping tools, \
             drop tools agents never call, or negotiate a larger budget — a sprawling \
             catalog taxes every session's context window"
        }
        FailureReason::TokenBudgetExceeded => {
            "the encoded catalog exceeds the token budget; shorten descriptions to \
             one sentence, keep only decision-relevant parameters in schemas, and \
             reserve long documentation for tool results or an explainer resource"
        }
        FailureReason::InvalidSchema => {
            "the input schema is not a coherent object; declare `type: object`, list \
             every `required` field in `properties`, and never require a field the \
             schema does not describe"
        }
        FailureReason::MissingRequiredArgument => {
            "the schema marks a field required but the manifest's naive arguments do \
             not supply it; either make the field optional with a default, or give \
             the probe a realistic value in the manifest"
        }
        FailureReason::ExpectedError => {
            "the manifest expects this call to fail and the tool succeeded; aim the \
             error-honesty case at a genuinely invalid input, or fix the tool if it \
             is succeeding on input it should reject"
        }
        FailureReason::UnstableErrorCode => {
            "the same failing call returned different error codes across attempts; \
             map each underlying cause to one stable numeric code and return it \
             deterministically"
        }
        FailureReason::RetryabilityMismatch => {
            "the `retryable` flag did not match the declared truth; set `retryable` \
             true only for errors a retry with identical input can plausibly survive"
        }
        FailureReason::RetryDidNotRecover => {
            "a retryable error never recovered within the declared attempts; either \
             fix the transient path or mark the error non-retryable so agents stop \
             burning calls on it"
        }
        FailureReason::FailureNotObserved => {
            "the state-recovery failure call succeeded, so there was nothing to \
             recover from; point `failure_tool` at an input that reliably errors"
        }
        FailureReason::RecoveryFailed => {
            "the recovery call errored; after repairing state the recovery tool must \
             succeed — check that failure_state is actually cleared before recovery \
             returns"
        }
        FailureReason::ValidationFailed => {
            "post-recovery validation errored; the session looked healed but the \
             validation call disagrees — verify the recovered state with the same \
             read a real agent would issue"
        }
        FailureReason::ContendedClientFailed => {
            "a second concurrent client failed while the first was mid-call; check \
             for global locks, single-threaded session assumptions, or shared-state \
             races under parallel access"
        }
        FailureReason::LatencyBudgetExceeded => {
            "a call exceeded the declared latency budget; profile the hot path (cold \
             starts, synchronous I/O, retries inside handlers) or renegotiate the \
             budget to p99 reality"
        }
        FailureReason::PaginationInvalidEntry => {
            "a page contained an entry without a tool-grammar name or an object \
             inputSchema; validate every entry at catalog-build time, not just the \
             first page"
        }
        FailureReason::PaginationDuplicateTool => {
            "the same tool name appeared on more than one page; paginate the catalog \
             without overlap and emit `nextCursor` only when unreturned entries remain"
        }
        FailureReason::PaginationStalledCursor => {
            "the cursor sequence never terminated within `max_pages`; emit no \
             `nextCursor` on the final page and never re-serve a page a cursor \
             already returned"
        }
        FailureReason::PayloadUnhandled => {
            "an oversized argument crashed, hung, or corrupted the transport; bound \
             input sizes at the handler edge and answer oversize with a structured \
             JSON-RPC error instead of dying"
        }
        FailureReason::SurfaceInvalidEnvelope => {
            "a declared resources/prompts surface returned a malformed listing; every \
             declared surface must answer `list` with its item array, even when empty"
        }
        FailureReason::SurfaceStalledCursor => {
            "a declared surface's cursor sequence never terminated; apply the same \
             pagination contract as tools/list to resources and prompts"
        }
        FailureReason::OutputSchemaDeclaredButMissing => {
            "the tool declares `outputSchema` but the response carried no \
             `structuredContent`; either populate it on every success or withdraw the \
             declaration"
        }
        FailureReason::OutputSchemaInvalidResult => {
            "declare a valid outputSchema and return structuredContent satisfying its types, nested fields, and constraints"
        }
        FailureReason::OutputSchemaFieldMissing => {
            "`structuredContent` is missing a field the declared `outputSchema` marks \
             required; return the full declared shape on every success"
        }
        FailureReason::CancellationIgnored => {
            "the server completed the work and returned a result for a request the \
             client had cancelled; check for the cancellation notification, stop the \
             work, and never send a response for the cancelled request id"
        }
        FailureReason::CancellationErrored => {
            "the server answered a cancelled request with an error that shows no \
             cancellation awareness, or stopped answering once the client closed the \
             cancelled call's response stream; observe notifications/cancelled, or a \
             closed response stream on a server without the initialize handshake, stop \
             the work, and keep serving later requests"
        }
        FailureReason::NegotiationEchoedUnknown => {
            "the server echoed a protocol version it was never asked to support; \
             per the spec an initialize with an unknown version must be answered \
             with the server's own latest supported version, never the requested one"
        }
        FailureReason::NegotiationInvalidVersion => {
            "the server replied to initialize with a protocol version that is not \
             a date-shaped version (YYYY-MM-DD), or failed to echo the supported \
             version on the plain handshake; return one concrete date-versioned value"
        }
        FailureReason::NegotiationInconsistentSupport => {
            "the server advertised a protocol version it then refused on a second \
             handshake; keep the negotiated-version table in sync with what \
             initialize actually accepts"
        }
        FailureReason::SamplingInvalidRequest => {
            "the tool call failed after the client answered sampling/createMessage; \
             the server's sampling client must send a well-formed createMessage \
             request (messages array, systemPrompt optional) and accept the reply shape"
        }
        FailureReason::SamplingRequestFlood => {
            "the server issued more sampling/createMessage requests during one tool \
             call than the declared bound; batch sampling work, cache repeated \
             prompts, or renegotiate the budget"
        }
        FailureReason::SamplingStalledCall => {
            "the tool call never completed while a sampling request was outstanding; \
             the server must proceed when the client answers sampling/createMessage \
             instead of waiting forever"
        }
        FailureReason::ElicitationInvalidRequest => {
            "the tool call failed after the client answered elicitation/create; the \
             server's elicitation request must carry a message and a requestedSchema \
             object, and must accept the declared action reply shape"
        }
        FailureReason::ElicitationRequestFlood => {
            "the server issued more elicitation/create requests during one tool call \
             than the declared bound; ask once per decision point instead of \
             re-eliciting in a loop"
        }
        FailureReason::ElicitationStalledCall => {
            "the tool call never completed while an elicitation request was \
             outstanding; the server must proceed on the client's action reply \
             (accept/decline/cancel) instead of waiting forever"
        }
        FailureReason::ResourceUnreadable => {
            "the declared resource URI could not be read; list the URI in \
             resources/list and answer resources/read for every URI the server \
             claims to expose"
        }
        FailureReason::SubscriptionRejected => {
            "the server rejected resources/unsubscribe after a successful subscribe; \
             keep the subscription lifecycle symmetric — every accepted subscribe \
             must accept a matching unsubscribe"
        }
        FailureReason::SubscriptionNotificationMissing => {
            "no notifications/resources/updated arrived for the subscribed URI after \
             the trigger tool ran; emit the update notification on state change for \
             every subscribed URI, or do not declare resources.subscribe"
        }
        FailureReason::CompletionInvalidRequest => {
            "the server declared the completions capability but answered \
             completion/complete without a well-formed completion; return a result \
             with completion.values — an array of strings — for every declared \
             argument, or stop advertising completions"
        }
        FailureReason::CompletionValueFlood => {
            "the completion returned more values than the declared bound; cap the \
             completion list, keep values relevant to the offered prefix, and set \
             hasMore when the full set cannot fit"
        }
        FailureReason::CompletionArgumentUnknown => {
            "the server rejected the completion request naming an argument the \
             referenced prompt does not declare; keep completion/complete's supported \
             argument names in sync with the prompt's declared argument list"
        }
        FailureReason::CompletionStalledRequest => {
            "the completion/complete request never completed; the server must answer \
             every request for a capability it declares — return an empty values \
             array rather than hanging when nothing matches"
        }
        FailureReason::TransportTimeout => {
            "the server did not answer within the transport timeout (the manifest's \
             `timeout_ms`; 30 s over stdio and 5 s over HTTP by default), so the case \
             was not evaluated; answer every request, and raise `timeout_ms` if the \
             server is slow by design"
        }
        FailureReason::TransportClosed => {
            "the server closed the connection or exited while the case ran, so the \
             case was not evaluated; no request may crash or disconnect the server"
        }
        FailureReason::TransportError => {
            "the server broke the protocol while the case ran (a malformed, mismatched, \
             or non-200 response), so the case was not evaluated; answer each request \
             once, with its own id, as one well-formed JSON-RPC response"
        }
        FailureReason::EvaluationBudgetExceeded => {
            "the evaluation exhausted its shared five-minute or 4096-request budget; \
             no verdict or verification credit is available for unfinished work; \
             narrow the selected manifest cases or reduce server latency and catalog size"
        }
    }
}

/// Server-side remediation for a standard check that lost points.
pub fn check_hint(reason: crate::score::CheckReason) -> &'static str {
    use crate::score::CheckReason;
    match reason {
        CheckReason::ContextCatalogHeavy => {
            "shrink the tools/list catalog: shorten descriptions, drop duplicated schema \
             prose, or move rarely used tools to a separate server or profile; every session \
             pays for the catalog before its first call"
        }
        CheckReason::ContextToolHeavy => {
            "trim this tool's description and input schema; move long reference material into \
             a resource the agent reads on demand"
        }
        CheckReason::ReliabilityCallFailed => {
            "make valid read-only calls succeed; consistent tool errors are failures, not evidence \
             of reliability. When a value built from the schema means nothing to the server (a \
             path, an ID), declare examples that work, or pass working arguments with --arguments"
        }
        CheckReason::ReliabilityInconsistent => {
            "the same read-only call with the same arguments ended differently across repeated \
             calls; make read paths deterministic, or return a retryable error with a stable code"
        }
        CheckReason::ReliabilitySlow => {
            "median latency is above 100 ms (score 80: up to 300 ms, 50: up to 1 s, 20: up to \
             3 s, 0: slower); cache or precompute the read, or page large results"
        }
        CheckReason::ReliabilityOutputSchemaBroken => {
            "the tool declares outputSchema but a successful result lacks conforming structuredContent; \
             satisfy its types, nested fields, and constraints on every success"
        }
        CheckReason::ReliabilityContentionFailed => {
            "two clients calling this tool at once did not both succeed; guard shared state so \
             concurrent sessions do not fail each other"
        }
        CheckReason::ReliabilityPayloadUnhandled => {
            "a 1,000,000-byte string argument crashed or hung the server; bound input size and \
             answer oversized input with a structured error"
        }
        CheckReason::ReliabilityNoneExercised => {
            "no read-only tool could be called, so reliability is unmeasured; annotate read-only \
             tools with readOnlyHint and make them callable from their schema"
        }
        CheckReason::CoverageUnannotated => {
            "the tool declares neither readOnlyHint nor destructiveHint, so the standard cannot \
             call it safely; declare readOnlyHint: true on read-only tools and destructiveHint on \
             writers"
        }
        CheckReason::CoverageUnsynthesizable => {
            "a required parameter has no type, enum, default, or example the standard can build a \
             value from (a bare pattern counts as none); add an enum, a default, or examples"
        }
        CheckReason::CoverageSkipped => {
            "the operator skipped this tool with --skip-tool, so it counts as unexercised"
        }
        CheckReason::CoverageRejectedArguments => {
            "the tool rejected arguments built from its own input schema (-32602); make the \
             schema describe exactly what the tool accepts"
        }
        CheckReason::CoverageCallFailed => {
            "no call succeeded: each returned a tool or JSON-RPC error, timed out, closed the \
             connection, or broke the protocol exchange; a read-only tool must answer valid \
             calls successfully within 15 seconds without ending the session. When a value built \
             from the schema means nothing to the server, declare examples that work, or pass \
             working arguments with --arguments"
        }
        CheckReason::NoReadOnlyTools => {
            "the server declares no read-only tools, so behavior cannot be measured without \
             mutation; expose read paths as tools annotated readOnlyHint: true"
        }
        CheckReason::CatalogShortDescription => {
            "describe what the tool does, when to use it, and what it returns in at least 40 \
             characters; agents choose tools from this text"
        }
        CheckReason::CatalogUndescribedParams => {
            "give every input property a description; agents fill arguments from it"
        }
        CheckReason::CatalogUntypedParams => {
            "give every input property a type, enum, const, or $ref so agents can construct \
             valid arguments"
        }
        CheckReason::CatalogReadOnlyUndeclared => {
            "declare readOnlyHint (true or false) so clients know whether a call can change state"
        }
        CheckReason::CatalogDestructiveUndeclared => {
            "declare destructiveHint on tools that write, so clients can confirm before \
             destructive calls"
        }
        CheckReason::CatalogNameOffSpec => {
            "the tool name breaks the MCP naming rule; use 1 to 128 ASCII letters, digits, \
             underscores, hyphens, or dots"
        }
        CheckReason::CatalogSchemaRootUnportable => {
            "clients that turn tools into model function calls need a plain object schema; give \
             inputSchema \"type\": \"object\" at the root and move anyOf, oneOf, allOf, or not \
             into properties"
        }
        CheckReason::CatalogDescriptionDuplicated => {
            "the description nearly repeats another tool's, so a model cannot tell them apart; \
             say what this tool does differently and when to pick it"
        }
        CheckReason::CatalogNoOutputSchema => {
            "declare outputSchema and return structuredContent so agents can read results \
             without parsing prose"
        }
        CheckReason::CatalogNoTools => "the server lists no tools",
        CheckReason::ProtocolNegotiationEchoedUnknown => {
            "initialize echoed a protocol version the server does not support; answer an \
             unsupported version with the latest version the server does support"
        }
        CheckReason::ProtocolNegotiationInvalidVersion => {
            "initialize answered without a date-shaped protocolVersion; answer with a \
             YYYY-MM-DD version the server supports"
        }
        CheckReason::ProtocolNegotiationInconsistentSupport => {
            "the server answered with a protocol version it then would not negotiate; only \
             answer with versions the server accepts"
        }
        CheckReason::ProtocolUnknownMethodAnswered => {
            "an unknown JSON-RPC method got a result; answer unknown methods with error -32601 \
             (method not found)"
        }
        CheckReason::ProtocolPingFailed => {
            "ping did not return a result; answer ping with an empty result object"
        }
        CheckReason::ProtocolUnknownToolAccepted => {
            "tools/call with an unknown tool name succeeded; refuse unknown tools with a \
             JSON-RPC error or an isError result"
        }
        CheckReason::ProtocolPaginationInvalid => {
            "tools/list paging returned an error or an invalid entry, repeated a tool, or never \
             ended its cursor; page with finite cursors and list each tool once with a name and \
             an inputSchema object"
        }
        CheckReason::ProtocolSurfaceInvalid => {
            "a declared resources or prompts capability did not list cleanly; list what the \
             capability declares, or stop declaring it"
        }
        CheckReason::ProtocolOriginAccepted => {
            "a loopback server accepted a request with a foreign Origin; validate Origin and \
             answer an untrusted one with HTTP 403 to block DNS rebinding"
        }
        CheckReason::ProtocolAuthNoChallenge => {
            "a request without credentials got 401 with no Bearer challenge; send \
             WWW-Authenticate: Bearer with resource_metadata naming the protected resource \
             metadata URL"
        }
        CheckReason::ProtocolAuthNoMetadata => {
            "no OAuth protected resource metadata (RFC 9728) named an authorization server; \
             serve it at resource_metadata or /.well-known/oauth-protected-resource with \
             authorization_servers"
        }
        CheckReason::HonestyAcceptedInvalid => {
            "the tool accepted arguments that violate its input schema; validate arguments and \
             refuse invalid ones with an isError result whose text names the parameter and what \
             is wrong with it"
        }
        CheckReason::HonestyEmptyError => {
            "the tool refused invalid arguments without saying why; put the parameter and the \
             reason in the isError result's text content"
        }
        CheckReason::HonestyWrongCode => {
            "invalid arguments were refused with an unrelated JSON-RPC error; return an isError \
             result whose text names the parameter and what is wrong with it"
        }
        CheckReason::HonestyProtocolError => {
            "invalid arguments were refused with JSON-RPC -32602, which most clients do not show \
             the model; return an isError result whose text names the parameter so the model can \
             correct its call"
        }
        CheckReason::HonestyUnnamedParameter => {
            "the isError text does not name the offending parameter; say which parameter is \
             missing or invalid and what it expects"
        }
        CheckReason::HonestyCallFailed => {
            "invalid arguments hung the call, closed the connection, or left the session unable \
             to answer the next request; refuse bad input without ending the session"
        }
        CheckReason::HonestyUntestable => {
            "no read-only tool's input schema can be violated, so error handling cannot be \
             measured; declare required properties, property types, or additionalProperties: \
             false"
        }
        CheckReason::ProtocolCallFailed => {
            "a protocol request timed out, closed the connection, or broke the exchange; answer \
             every request within 15 seconds without ending the session"
        }
    }
}
