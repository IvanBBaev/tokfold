# JSON output reference

Every key of every JSON object the `tokfold` CLI prints or writes of its own, with its
type and when it is there. What a number counts is defined in the CLI README
([`crates/tokfold-cli/README.md`](../crates/tokfold-cli/README.md), section
*Subcommands*, and *Using it as a Claude Code hook*); this page is the key list and a
short reminder of each meaning.

`crates/tokfold-cli/tests/json_keys.rs` runs the built binary on synthetic inputs, parses
the tables below, and fails when an object it prints holds a key this page does not list
for it, lacks one this page lists, holds them in another order, or holds a value of
another type than the *Type* column says. It also fails when its inputs reach no
object for a key listed here, so every key below is printed by at least one of its runs;
the runs with an exact tokenizer happen only in a build with the `tiktoken` feature, and
only there are the keys they alone print required.

The outputs:

| Output | Printed by |
|---|---|
| [`stats`](#tokfold-stats---json) | `tokfold stats --json`, on standard output |
| [`bench`](#tokfold-bench---json) | `tokfold bench --json`, on standard output |
| [`bench-payloads`](#tokfold-bench---payloads---json) | `tokfold bench --payloads --json`, on standard output |
| [`hook-log`](#the-tokfold-hook---log-line) | `tokfold hook --log PATH`, one line appended to `PATH` per run |
| [`hook-reply`](#the-tokfold-hook-reply) | `tokfold hook`, on standard output, when it replaces a result |
| [`hook-config`](#tokfold-hook---print-config) | `tokfold hook --print-config`, on standard output |
| [`report`](#tokfold-report---json) | `tokfold report --json`, on standard output |

Not here: `compress`, `expand` and `expand --rendering` print the caller's own data, not
keys of tokfold's. The JSON-RPC messages of `tokfold mcp` are the MCP server's contract
and are described in [`crates/tokfold-mcp/README.md`](../crates/tokfold-mcp/README.md);
the `stats` object of its replies has the keys of the `stats` output without the keys
marked *with* a flag.

## How to read the tables

- **Key** is the key, in the order the object holds it. A row `...` stands for the keys
  of the shape its *Type* names, in that shape's order, at that place.
- **Type** is `string`, `integer` (a JSON number without a fraction or an exponent),
  `number` (any JSON number; a whole value can be printed either way), `boolean`, or a
  shape defined on this page. `array of X` is an array whose every element is an `X`.
  `or null` means the value can be `null`. `any JSON value` is not described here.
- **Present** is `always`, or the flag the key needs. A key that is not present
  is absent from the object, not `null`.

Each of `stats`, `bench`, `bench-payloads`, `hook-reply` and `report` is one line: one
JSON object followed by a newline. `hook-log` is one such line per hook run.
`hook-config` is one object spread over several indented lines.

An array can be empty; the shape of its elements is listed all the same.

## `tokfold stats --json`

<!-- output: stats -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `bytesBefore` | integer | always | Bytes of the input. |
| `bytesAfter` | integer | always | Bytes of the rendering. |
| `estTokensBefore` | integer | always | The engine's heuristic estimate of the input's tokens. |
| `estTokensAfter` | integer | always | The same estimate of the rendering's tokens. |
| `byteRatio` | number | always | `bytesAfter / bytesBefore`, not rounded. |
| `tokenRatio` | number | always | `estTokensAfter / estTokensBefore`, not rounded. |
| `encoder` | string | always | The encoder that won: `passthrough`, `minify`, `tabular`, `refs`, `jsonl`, `grid`, or `unknown`. |
| `encoderId` | integer | always | Its wire id, `0` to `5`. |
| `tokenizerId` | integer | always | The id of the estimator the engine priced with: `0`, the heuristic, whatever `--tokenizer` names. |
| `minSavingBps` | integer | always | The margin the gate applied, in basis points. |
| `fidelity` | string | always | The engine's fidelity label for the pass: `lossless`, `lossy` or `unknown`. |
| `realTokensBefore` | integer | with `--tokenizer cl100k` or `o200k` | The input's tokens in that exact tokenizer. |
| `realTokensAfter` | integer | with `--tokenizer cl100k` or `o200k` | The rendering's tokens in it; on the passthrough path equal to `realTokensBefore`. |
| `realTokenRatio` | number | with `--tokenizer cl100k` or `o200k` | `realTokensAfter / realTokensBefore`. |
| `realTokenizerId` | integer | with `--tokenizer cl100k` or `o200k` | `2` for `cl100k`, `3` for `o200k`. |
| `candidates` | array of [Candidate](#candidate) | with `--explain` | Every encoder the profile offered, in the order it was tried; empty when none was offered. |

### Candidate

<!-- shape: Candidate -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `encoder` | string | always | The encoder's name, as in `encoder` above. |
| `encoderId` | integer | always | Its wire id. |
| `verdict` | string | always | `declined`, `not_a_win`, `under_margin`, `lost` or `won`. |
| `estTokens` | integer or null | always | Its heuristic estimate; `null` for a declined encoder. |
| `bytes` | integer or null | always | Its rendering's bytes; `null` for a declined encoder. |

## `tokfold bench --json`

The transcript mode. A *result* is one main-chain `tool_result` block with text; the
`sidechain` object holds the sidechain ones. Tokens are counted with `--tokenizer`.

<!-- output: bench -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tokenizer` | string | always | What tokens are counted with: `heuristic`, `cl100k-base` or `o200k-base`. |
| `tokenizerId` | integer | always | Its id: `0`, `2` or `3`. |
| `profile` | string | always | The profile `--profile` named: `conservative`, `balanced` or `aggressive`. The tool, class and server figures use it. |
| `files` | integer | always | Transcripts read or tried: the regular `*.jsonl` files under `PATH`, or `PATH` itself when it is a file; unreadable ones included. |
| `skippedEntries` | integer | always | Links and special files skipped, never opened. |
| `unreadable` | integer | always | Files, directories and entries that could not be read. |
| `records` | integer | always | Main-chain records parsed. |
| `sidechainRecordsSkipped` | integer | always | Sidechain records, left out of every main-chain figure; equals `sidechain.records`. |
| `unparsedLines` | integer | always | Lines that are not UTF-8 text holding one JSON object. |
| `repeatedResults` | integer | always | Results skipped as a repeat of an id in the same file before the next compaction. |
| `failedMcpResults` | integer | always | Results of `mcp__` tools with `"is_error": true`, out of the hook-matched side. |
| `compactions` | integer | always | Compaction boundaries; consecutive ones count once. |
| `filter` | [Filter](#filter) | with `--since` or `--project` | The filters, and what they left out. With them, `records`, `sidechainRecordsSkipped`, `repeatedResults`, `failedMcpResults`, `compactions` and every figure after them count admitted records alone. |
| `tools` | array of [ToolRow](#toolrow) | always | One row per tool name, most tokens first; with `--top N`, the first `N` of them. |
| `toolsLeftOut` | [ToolsLeftOut](#toolsleftout) | with `--top` | The tools `--top` left out of `tools`, summed. |
| `total` | [Row](#row) | always | The sum over all tools. |
| `hookMatched` | [Row](#row) | always | The sum over the results the `mcp__.*` matcher reaches. |
| `servers` | array of [ServerRow](#serverrow) | always | The hook-matched results by MCP server; they sum to `hookMatched`. |
| `bill` | [Bill](#bill) | always | The bill the transcripts record, and the shares of it. |
| `profiles` | array of [BenchProfile](#benchprofile) | always | The two sums under each of the three profiles. |
| `distribution` | [Distribution](#distribution) | always | How the results spread, every result weighing the same. |
| `sidechain` | [Sidechain](#sidechain) | always | The sidechain (subagent) results, judged by the same rule and not priced. |

### Filter

<!-- shape: Filter -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `since` | string or null | always | `--since` as the moment it names, in RFC 3339 and UTC (`2026-12-01T00:00:00Z`); `null` without it. |
| `project` | string or null | always | `--project` as given; `null` without it. |
| `recordsLeftOut` | integer | always | Records left out, main chain and sidechain: the sum of the next four. |
| `beforeSince` | integer | always | Records whose `timestamp` is before `since`. |
| `withoutTimestamp` | integer | always | Records with no `timestamp` the grammar of `--since` reads, under `--since`. |
| `otherProject` | integer | always | Records whose `cwd` is neither `project` nor below it. |
| `withoutCwd` | integer | always | Records with no string `cwd`, under `--project`. |
| `resultsLeftOut` | integer | always | Main-chain results the left-out records hold, after the repeat rule: what the unfiltered report would add to `total.results`. |
| `sidechainResultsLeftOut` | integer | always | The same for `sidechain.total.results`. |
| `requestsLeftOut` | integer | always | Requests met only in left-out records, so not in `bill`. |

### ToolsLeftOut

<!-- shape: ToolsLeftOut -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tools` | integer | always | The tools left out of `tools`; `0` when `--top` is not below their number. |
| ... | [Row](#row) | always | |

### ToolRow

<!-- shape: ToolRow -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tool` | string | always | The tool's name from the transcript, or `(unknown)`. |
| `hookMatcher` | boolean | always | Whether the `mcp__.*` matcher selects the name. |
| ... | [Row](#row) | always | |

### ServerRow

<!-- shape: ServerRow -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `server` | string | always | The text between `mcp__` and the next `__`, or all of the rest; can be empty. |
| `tools` | integer | always | The server's tools with a hook-matched result. |
| ... | [Row](#row) | always | |

### Row

<!-- shape: Row -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results counted. |
| `tokensBefore` | integer | always | Their tokens as found. |
| `tokensAfter` | integer | always | Their tokens with each replaced text swapped for its rendering, under `profile`. |
| `ratio` | number | always | `tokensAfter / tokensBefore`; `1` without tokens. |
| `replaced` | integer | always | Results with at least one text replaced, under `profile`. |
| `classes` | [Classes](#classes) | always | The results by class, under `profile`; the classes sum to the row. |

### Classes

<!-- shape: Classes -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `notJson` | [Count](#count) | always | Refused: not JSON or JSON Lines. |
| `tooLarge` | [Count](#count) | always | Refused: over the input size limit. |
| `tooDeep` | [Count](#count) | always | Refused: nested too deep. |
| `refusedOther` | [Count](#count) | always | Refused for another reason. |
| `passthrough` | [Count](#count) | always | Accepted, and passthrough won. |
| `notShorter` | [EncodedCount](#encodedcount) | always | An encoder won with a rendering not shorter in bytes, so the hook leaves the result alone. |
| `alreadyReplaced` | [AlreadyReplaced](#alreadyreplaced) | always | A text holds a tokfold rendering already. |
| `replaced` | [EncodedCount](#encodedcount) | always | Replaced. |

### Count

<!-- shape: Count -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results in the class. |
| `tokensBefore` | integer | always | Their tokens as found. |

### EncodedCount

<!-- shape: EncodedCount -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results in the class. |
| `tokensBefore` | integer | always | Their tokens as found. |
| `renderingTokens` | integer | always | Their tokens with the class's renderings in place. |
| `encoders` | array of [EncoderCount](#encodercount) | always | The class split by the encoder that won, by id, `mixed` last. |

### EncoderCount

<!-- shape: EncoderCount -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `encoder` | string | always | The encoder's name as in `stats`, or `mixed` for results whose texts different encoders won. |
| `encoderId` | integer or null | always | Its wire id; `null` for `mixed`. |
| ... | [EncoderFigures](#encoderfigures) | always | |

### EncoderFigures

<!-- shape: EncoderFigures -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results this encoder won. |
| `tokensBefore` | integer | always | Their tokens as found. |
| `renderingTokens` | integer | always | Their tokens with its renderings in place. |

### AlreadyReplaced

<!-- shape: AlreadyReplaced -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results with a text that opens as a tokfold rendering and decodes. |
| `tokensFound` | integer | always | Their tokens as found; every other figure counts them so. |
| `reconstructedTokensBefore` | integer | always | Their tokens with the JSON each rendering decodes to in its place: a reconstruction, not the original text. |
| `foundOverReconstructed` | number or null | always | `tokensFound / reconstructedTokensBefore`; `null` without reconstructed tokens. |

### Bill

<!-- shape: Bill -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `requests` | integer | always | Requests, one per request id. |
| `inputTokens` | integer | always | Uncached input tokens. |
| `cacheWrite5mTokens` | integer | always | Five-minute cache writes. |
| `cacheWrite1hTokens` | integer | always | One-hour cache writes. |
| `cacheReadTokens` | integer | always | Cache reads. |
| `outputTokens` | integer | always | Output tokens. |
| `multipliers` | [Multipliers](#multipliers) | always | The price of each kind of token, in base-input units. |
| `units` | number | always | The bill in base-input units. |
| `writeMultiplier` | number or null | always | The blended price `W` of a token written: input and both cache writes, weighted by volume; `null` without any. |
| `meanLaterRequests` | number or null | always | The mean number of requests that follow a result before the next compaction, each result weighted by its tokens; `null` without tokens. |
| `toolResultShare` | number or null | always | What the results cost, over the bill. The units mix: results in `tokenizer` tokens, the bill in Claude's. |
| `savingShare` | number or null | always | What `profile` would save on all tools, over the bill. |
| `hookMatchedSavingShare` | number or null | always | The same for the hook-matched results. |
| `money` | [Money](#money) | with `--base-price` | The bill, the results' cost and the savings in the caller's currency: a model, not an invoice. |

### Money

<!-- shape: Money -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `basePrice` | number | always | `--base-price`: what `unitsPerBasePrice` base-input units cost, in a currency the report does not name. |
| `unitsPerBasePrice` | number | always | `1000000`. A base-input unit is what one uncached input token costs. |
| `bill` | number or null | always | `units × basePrice / unitsPerBasePrice`; `null` when that is not a finite number. |
| `toolResults` | number or null | always | What the results cost, at the same price; `null` without `writeMultiplier` or when not finite. Counted in `tokenizer` tokens. |
| `saving` | number or null | always | What `profile` would save on all tools, at the same price; `null` as for `toolResults`. |
| `hookMatchedSaving` | number or null | always | The same for the hook-matched results. |

### Multipliers

<!-- shape: Multipliers -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `input` | number | always | `1`. |
| `cacheWrite5m` | number | always | `1.25`. |
| `cacheWrite1h` | number | always | `2`. |
| `cacheRead` | number | always | `0.1`. |
| `output` | number | always | `5`. |

### BenchProfile

<!-- shape: BenchProfile -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `profile` | string | always | `conservative`, `balanced` or `aggressive`, in that order. |
| `total` | [PricedFigures](#pricedfigures) | always | All tools under this profile. |
| `hookMatched` | [PricedFigures](#pricedfigures) | always | The hook-matched results under it. |

### PricedFigures

<!-- shape: PricedFigures -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| ... | [Figures](#figures) | always | |
| `savingShare` | number or null | always | What this profile would save on these results, over the bill. |

### Figures

<!-- shape: Figures -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `replaced` | integer | always | Results replaced under this profile. |
| `tokensAfter` | integer | always | Their tokens after under it. |
| `ratio` | number | always | `tokensAfter` over the tokens before; `1` without tokens. |

### Distribution

<!-- shape: Distribution -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| ... | [DistributionHead](#distributionhead) | always | |
| `profiles` | array of [DistributionProfile](#distributionprofile) | always | One entry per profile, in the order of `profiles`. |

### DistributionHead

<!-- shape: DistributionHead -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tokenizer` | string | always | What the sizes are counted with, as `tokenizer` above. |
| `largeFromTokens` | integer | always | The tokens before from which a result is large: `1000`. |
| `definitions` | [Definitions](#definitions) | always | What the figures mean, in words. |

### Definitions

<!-- shape: Definitions -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `result` | string | always | What one result of this distribution is. |
| `medianRatio` | string | always | Which median is given. |
| `unchanged` | string | always | What unchanged means. |

### DistributionProfile

<!-- shape: DistributionProfile -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `profile` | string | always | The profile. |
| `total` | [Spreads](#spreads) | always | All the results of this set. |
| `hookMatched` | [Spreads](#spreads) | always | The hook-matched ones. |

### Spreads

<!-- shape: Spreads -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `allSizes` | [Spread](#spread) | always | Over every result. |
| `large` | [Spread](#spread) | always | Over the results of `largeFromTokens` tokens before or more. |

### Spread

<!-- shape: Spread -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `results` | integer | always | Results in the set. |
| `medianRatio` | number or null | always | The median of tokens after over tokens before; `null` without a result. |
| `unchanged` | integer | always | Results not replaced. |
| `unchangedShare` | number or null | always | `unchanged / results`; `null` without a result. |

### Sidechain

<!-- shape: Sidechain -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `records` | integer | always | Sidechain records parsed. |
| `repeatedResults` | integer | always | Results skipped: an id seen before in the file, or one the file's main chain holds. |
| `failedMcpResults` | integer | always | Failed `mcp__` results, out of `hookMatched`. |
| `resultsWithIdInSeveralFiles` | integer | always | Counted results whose id another file holds too. |
| `priced` | boolean | always | `false`: a subagent's requests are not in the bill. |
| `total` | [Row](#row) | always | All sidechain results. |
| `hookMatched` | [Row](#row) | always | Those the `mcp__.*` matcher reaches. |
| `profiles` | array of [SidechainProfile](#sidechainprofile) | always | The two sums under each profile. |
| `distribution` | [Distribution](#distribution) | always | How the sidechain results spread. |

### SidechainProfile

<!-- shape: SidechainProfile -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `profile` | string | always | The profile. |
| `total` | [Figures](#figures) | always | All sidechain results under it. |
| `hookMatched` | [Figures](#figures) | always | The hook-matched ones under it. |

## `tokfold bench --payloads --json`

One result per `*.json` file, with one text. A key of the transcript mode that has no
meaning here is absent; a key that is kept has the name, place and meaning it has there.

<!-- output: bench-payloads -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `mode` | string | always | `payloads`. The transcript mode has no such key. |
| `tokenizer` | string | always | As in `bench`. |
| `tokenizerId` | integer | always | As in `bench`. |
| `profile` | string | always | As in `bench`; `total` uses it. |
| `files` | integer | always | Payloads read or tried: the regular `*.json` files under `PATH`, or `PATH` itself when it is a file; unreadable and empty ones included. |
| `skippedEntries` | integer | always | Links and special files skipped. |
| `unreadable` | integer | always | Files, directories and entries that could not be read. |
| `emptyFiles` | integer | always | Empty files, which are no result. |
| `total` | [Row](#row) | always | Every result. |
| `profiles` | array of [PayloadsProfile](#payloadsprofile) | always | The results under each of the three profiles. |
| `distribution` | [PayloadsDistribution](#payloadsdistribution) | always | How the results spread. |

### PayloadsDistribution

<!-- shape: PayloadsDistribution -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| ... | [DistributionHead](#distributionhead) | always | |
| `profiles` | array of [PayloadsDistributionProfile](#payloadsdistributionprofile) | always | One entry per profile; no `hookMatched`. |

### PayloadsDistributionProfile

<!-- shape: PayloadsDistributionProfile -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `profile` | string | always | The profile. |
| `total` | [Spreads](#spreads) | always | Every result. |

### PayloadsProfile

<!-- shape: PayloadsProfile -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `profile` | string | always | The profile. |
| `total` | [Figures](#figures) | always | Every result under it. |

## The `tokfold hook --log` line

One line per hook run, whatever its outcome, a dry run's included. Every key is always
there; a number the run did not measure is `null`.

<!-- output: hook-log -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tool` | string or null | always | The tool's name from the event; `null` when the run did not read one. |
| `outcome` | string | always | `replaced`, `write_failed`, `would_replace`, `not_cheaper`, `passthrough`, `rejected`, `no_tokenizer`, `not_a_string`, `other_event`, `unreadable` or `panicked`. |
| `encoder` | string or null | always | The encoder that won every summed text, as named in `stats`, or `mixed`. |
| `bytesBefore` | integer or null | always | Bytes of the summed texts. |
| `bytesAfter` | integer or null | always | Bytes of their renderings, once the engine accepted them. |
| `estTokensBefore` | integer or null | always | The engine's estimate of the texts' tokens. |
| `estTokensAfter` | integer or null | always | The same of the renderings'. |
| `realTokensBefore` | integer or null | always | Tokens in the exact tokenizer, where `--tokenizer cl100k` or `o200k` priced a rendering. |
| `realTokensAfter` | integer or null | always | The same of the renderings. |
| `texts` | integer or null | always | Non-empty texts in the result; `null` where nothing was judged. |
| `outcomeTexts` | integer or null | always | Texts that got `outcome`; the numbers sum over these alone. |

## The `tokfold hook` reply

Printed only when at least one text is replaced, and never under `--dry-run`. Claude Code
reads it as the hook's output.

<!-- output: hook-reply -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `hookSpecificOutput` | [HookSpecificOutput](#hookspecificoutput) | always | |

### HookSpecificOutput

<!-- shape: HookSpecificOutput -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `hookEventName` | string | always | `PostToolUse`. |
| `updatedToolOutput` | any JSON value | always | The event's `tool_response`, with each replaced text swapped for its rendering. |

## `tokfold hook --print-config`

A fragment of Claude Code's `settings.json`.

<!-- output: hook-config -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `hooks` | [HookSettings](#hooksettings) | always | |

### HookSettings

<!-- shape: HookSettings -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `PostToolUse` | array of [HookEntry](#hookentry) | always | One entry. |

### HookEntry

<!-- shape: HookEntry -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `matcher` | string | always | `--matcher` as given, or `mcp__.*`. |
| `hooks` | array of [HookCommand](#hookcommand) | always | One command. |

### HookCommand

<!-- shape: HookCommand -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `type` | string | always | `command`. |
| `command` | string | always | `tokfold hook` and each flag given a value other than its default. |

## `tokfold report --json`

What the lines of a `hook --log` file add up to.

<!-- output: report -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `skippedLines` | integer | always | Lines that are not a JSON object with a string `outcome`. |
| ... | [LogRow](#logrow) | always | The whole log. |
| `unknownKeys` | array of [UnknownKey](#unknownkey) | always | Keys this build does not know, with the lines that carry each. |
| `tools` | array of [LogToolRow](#logtoolrow) | always | One row per tool name, most lines first. |
| `servers` | array of [LogServerRow](#logserverrow) | always | The tools of each MCP server summed, most lines first. |

### LogRow

<!-- shape: LogRow -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `lines` | integer | always | Lines counted. |
| `outcomes` | array of [OutcomeCount](#outcomecount) | always | The lines by outcome, most lines first. |
| `replaced` | [Saving](#saving) | always | What the `replaced` lines saved. |
| `wouldReplace` | [Saving](#saving) | always | What the `would_replace` lines of a dry run would have saved; in no other sum. |

### LogToolRow

<!-- shape: LogToolRow -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `tool` | string or null | always | The tool's name; `null` for the lines that name none. |
| ... | [LogRow](#logrow) | always | |

### LogServerRow

<!-- shape: LogServerRow -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `server` | string | always | The text between `mcp__` and the next `__`, or all of the rest. |
| `tools` | integer | always | The server's tools in the log. |
| ... | [LogRow](#logrow) | always | |

### OutcomeCount

<!-- shape: OutcomeCount -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `outcome` | string | always | The outcome code as the log holds it. |
| `known` | boolean | always | Whether this build knows the code. |
| `lines` | integer | always | Lines with it. |
| `outcomeTexts` | integer | always | The sum of their `outcomeTexts`. |

### Saving

<!-- shape: Saving -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `lines` | integer | always | Lines with this outcome. |
| `bytes` | [Pair](#pair) | always | In bytes. |
| `estTokens` | [Pair](#pair) | always | In the engine's estimate. |
| `realTokens` | [Pair](#pair) | always | In exact tokens. The log does not name the tokenizer, so a log written under both `cl100k` and `o200k` mixes them. |

### Pair

<!-- shape: Pair -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `lines` | integer | always | Lines that carry both numbers of this measure; the sums are over these. |
| `before` | integer | always | The sum of the numbers before. |
| `after` | integer | always | The sum of the numbers after. |
| `saved` | integer | always | `before - after`; negative when the renderings are the larger side. |

### UnknownKey

<!-- shape: UnknownKey -->
| Key | Type | Present | Meaning |
|---|---|---|---|
| `key` | string | always | The key. |
| `lines` | integer | always | Lines that carry it. |
