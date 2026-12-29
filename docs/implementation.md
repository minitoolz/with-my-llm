# Implementation notes

These details are for contributors maintaining with-my-llm. For setup and everyday usage, see the [README](../README.md).

## Updater behavior

Updates come from [minitoolz/with-my-llm GitHub Releases](https://github.com/minitoolz/with-my-llm/releases). The updater compares semantic versions and never downgrades or installs prereleases. Linux uses static musl binaries; macOS uses Darwin binaries. Both x86_64 and ARM64 are supported. Selection follows the running binary's architecture, including Intel binaries running under Rosetta.

The updater downloads the matching archive and its `.sha256` file, verifies SHA-256, and stages the extracted binary beside the current executable before replacing it atomically. Download, checksum, or extraction failures leave the existing executable intact. Configuration and credentials are preserved. The installation directory must be writable; otherwise the command reports an error without attempting privilege escalation. Symlinked launchers update their resolved executable. Package-manager installations should be updated through their package manager.

`--check` only reads release metadata and verifies that matching assets are listed; it does not download binaries or change files. A missing release, missing platform asset/checksum, or GitHub rate limit is reported as an error. Updates run only when explicitly requested.

## Random-port substitution

Random-port substitution is always enabled when a `{PORT}` placeholder is used. Set **Random port candidates** in the main configuration menu to change the default `1024-65535`. Candidates can be single ports, inclusive ranges, or comma-separated combinations such as `3000, 8000 - 8100, 9000`. Spaces and tabs around `-` are optional and may be repeated. Ports must be between `1` and `65535`; empty entries and reversed ranges are rejected. Duplicate and overlapping candidates are counted once.

Use `{PORT}` in a backend URL, API key, access command, or cleanup command to insert the selected port. Matching ignores letter case, so `{port}` and `{PoRT}` also work. For example, combine `http://127.0.0.1:{PORT}/v1` with `ssh -N -L {port}:localhost:8000 user@host`. HTTP Basic credentials and web-search URLs/API keys also support the placeholder. Fixed values continue to work without a placeholder.

Immediately before starting backend access for a launch or connection test, with-my-llm picks a local TCP port that it can open, bind, and listen on. It skips this check when the backend has no `{PORT}` placeholder (unless the launch needs one for its web-search URL or API key). That port stays the same through access-command restarts and cleanup. with-my-llm saves the templates, not the substituted values. Availability checks cover local IPv4 and IPv6 (where supported), releasing the sockets before starting the access command, so another process can still claim the port during startup. Remote port availability is not checked. With `--specified-only`, if no candidate can be opened and listened on, with-my-llm stops before launching the tunnel or coding agent and prints `Unable to assign a port in the port range: ...`. Once the tunnel starts, it owns the selected port; with-my-llm waits for backend readiness before launching the coding agent. In the credential JSON, the setting is `"random_port_candidates": "1024-65535"`; existing configurations use this default automatically.

## Single-backend discovery with `--specified-only`

Leave both model fields blank to discover models from the backend's OpenAI-compatible `GET /v1/models` endpoint. All agents initially select the first model returned by the backend. This discovered default does not pin requests to that model. OpenCode and Pi also register the returned models in their session catalogs for model selection.

The bridge also exposes the discovered catalog to clients that request it. Discovery runs after backend access is established, uses the backend's credentials, and caches the list for the session. Restart with-my-llm to refresh it.

If discovery fails or returns no models, with-my-llm reports an error before launching the agent; set `--model MODEL` for servers without a model-list endpoint.

## Multi-backend discovery

By default, each backend owns its access session, resolved port, authenticated HTTP client, and discovery worker. Workers combine valid upstream lists with explicit model IDs for the backend, the current agent binding and the launch override. An unbound `--model` only adds an ID when there is a single backend. A non-success HTTP status or invalid or empty list leaves only explicit IDs. Without any IDs the worker withdraws its listing and retries discovery while keeping the access session open. Entries use `wmlm:<backend>/<raw ID>`. The backend component escapes `%` as `%25` and `/` as `%2F`. A request must resolve to a currently advertised ID. The bridge sends the raw ID through the existing protocol adapter and keeps the chosen upstream for the lifetime of the request, including streaming and auxiliary calls.

The soft and hard timers share a start time. A successful launch cancels the startup deadline and keeps workers running until agent exit or a shutdown signal. A transport failure or exited persistent access process withdraws only that backend, cleans up its access session, and retries after two seconds. Reconnect and cleanup commands run in separate POSIX sessions so an SSH password prompt cannot take the foreground terminal away from the agent. Managed health checks may detect outages sooner than the normal catalog refresh. A change in discovery warning triggers an immediate catalog refresh.

OpenCode receives an atomically replaced session-private config file. Pi loads a temporary extension that polls the in-memory bridge catalog and updates its provider when IDs change. Neither mechanism generates inference requests during discovery. Codex receives a session-private initial model catalog alongside the selected startup ID. Claude Code receives the startup model through its arguments and environment. Both send inference to the same live bridge.

After building, `python3 scripts/smoke_tunnel.py` exercises an installed OpenCode on a controlling PTY with a local TCP forwarder. It kills the forwarder, forces repeated reconnect failures, and checks the foreground process and conversation through the next successful turn in both launch modes.

## Managed access recovery

After initial backend readiness, with-my-llm automatically restarts persistent access commands that exit, with a one-second delay between attempts, while keeping the coding agent running. The command and its child processes are stopped when the agent exits. Preparation commands are not restarted just because they finish. A tunnel started separately from with-my-llm is not managed or restarted; configure its command under **Backend access** to enable this recovery.

For backends with an access command, with-my-llm also checks the authenticated model-list API every 30 seconds. Single-backend checks bypass the cached catalog and time out after 15 seconds. HTTP errors and unusable lists still demonstrate reachability. A transport failure, including a timeout or interrupted response body, runs the cleanup command, stops the old access process and its children, then relaunches the access command after a one-second delay. This applies to both command lifecycles and keeps the agent running during recovery. Failed restarts and process-monitoring errors are retried without terminating the agent, and polling resumes after readiness succeeds. Cleanup errors are reported but do not prevent restarting.

## Automatic agent arguments

`-arg` is normalized to `--arg` before Clap parsing, only before the forwarding separator and outside values of wmlm's `--config`, `--backend`, and `--model` options. Preview prints JSON and returns before access commands, port assignment, model discovery, bridge startup, or agent launch. OpenCode preview runs only `opencode --help`; disabled automatic arguments skip that probe too. Other previews share the launch argument builder, using placeholders for runtime-only values and the selected backend protocol/model from configuration.

`-x`/`--no-auto-args` suppresses all generated CLI arguments, not environment configuration or temporary Codex home isolation. User arguments remain intact. With automatic arguments enabled, OpenCode's top-level help determines whether to insert `--standalone`, after the supplied arguments but before their first literal `--`, unless already present before that separator. Preview reports only newly added arguments.

Warnings are advisory and emitted on stderr only when wmlm actually adds `--standalone`. Known command hints match leading `serve`, `service`, `plugin add/remove`, and `mcp add`; explicit `--server`/`--server=...` before the literal separator also triggers a warning. This deliberately does not reproduce OpenCode's full, version-dependent parser: options before a subcommand may prevent a hint, and ambiguous option values may resemble flags. The bypass remains available regardless of detection. Known conflicts are documented in [OpenCode PR #58505](https://github.com/anomalyco/opencode/pull/58505).

## Noninteractive configuration

`cfg` with no subcommand retains the TUI. `cfg show`, `backend add/edit/delete/test`, `bind/unbind`, `web-search`, and `ports` are parsed by `config_cli`. They load through `Config::load_from` and mutations save through `Config::save_at`, retaining shared validation, private file permissions, and atomic replacement. Each edit works on an in-memory configuration and saves only after all input and validation succeeds. Omitted backend fields are preserved; clear flags explicitly remove nullable fields. These are single-process read/modify/write operations, not a concurrency-safe merge mechanism; concurrent editors can overwrite each other's changes.

JSON is emitted on stdout for successful noninteractive commands; diagnostics use stderr, including access and cleanup subprocess output during connection tests. `show` redacts auth token/username/password and Brave API keys unless `--show-secrets` is explicit. Access/cleanup shell strings remain visible and are not scanned for embedded secrets. Redacted output is for inspection, not round-trip import. Auth JSON can be read from a file or stdin, and malformed secret input is reported without echoing serde's value-bearing errors. Brave keys accept one trailing LF or CRLF. No agent or access command is run during a mutation or inspection. `backend test` and the TUI share `connection_test::test_connection`, including authenticated discovery, random port resolution, signal handling, and cleanup. If the server responds without a usable list, the TUI offers model ID entry when needed. The CLI warns on stderr and returns the configured ID, or exits with guidance to configure one.

The legacy `-arg` normalization stops when the `cfg` subcommand is reached, so cfg option values are not rewritten. The global `--config` option is available at every subcommand level. CLI integration tests cover omitted-field preservation, clear operations, deletion of dependent bindings, rejected edits without file changes, redaction, stdin secrets, and backend model discovery with cleanup.

## General help and coding-agent guidance

An invocation with no arguments is routed through Clap's `--help` path, with the same stdout, stderr, and successful exit status. `agents` is a management subcommand that prints the compiled package version and runtime guidance embedded from `src/agent_help.rs`. Neither help nor `agents` loads credentials, probes installed agents, or starts backend access. Launch-only options cannot be combined with `agents`. General help advertises `wmlm agents`; runtime instructions stay outside the human-oriented README and are shipped with the binary so a source checkout is not required.
