# grow-service

Vertical Farm grow-data backend for aHoy's grow system. It implements DATA_SPEC v0.7 §2–§4b (on the box: `/workspace/grow-pipeline/DATA_SPEC.md`). Stack: Rust (edition 2024), axum 0.8, sqlx 0.9 and Postgres 16, in the same house style as `../sampai/backend`.

**Hard rule: the service only reads, checks and logs. It never actuates.**
- There is no code path that sends a command to a controller.
- An approved suggestion stays `approved`.
- `POST /v1/suggestions/{id}/send` always answers `503 sending_disabled`. This is behind `GROW_CONTROLLER_SEND`, which defaults to off. Even with the flag on, nothing is sent, because no controller integration exists.
- The controller ack endpoint exists for later. Today it can only answer 409, because no suggestion is ever `sent`.
- The pump, backup timer, 8-minute alarm, watchdog and interlocks aren't reachable through the API at all.

## Run

Postgres is the private cluster also used by Sampai. It uses a Unix socket only, on port 5433, and does not start on boot.

```sh
# start Postgres if it isn't running (check: pg_ctl ... status)
/usr/lib/postgresql/16/bin/pg_ctl -D ~/.local/share/sampai-pg/data -l ~/.local/share/sampai-pg/postgres.log \
  -o "-p 5433 -k $HOME/.local/share/sampai-pg/run -c listen_addresses=''" start

export DATABASE_URL="postgres:///grow?host=$HOME/.local/share/sampai-pg/run&port=5433"   # the default if unset
cd ~/git/sandbox/grow-service
cargo build --release
# (re)start on 127.0.0.1:8790 in the background, log in ./grow-service.log, pid in ./grow-service.pid
pkill -F grow-service.pid 2>/dev/null; nohup ./target/release/grow-service serve > grow-service.log 2>&1 & echo $! > grow-service.pid
curl -s http://127.0.0.1:8790/health
```

Migrations run automatically at startup (`grow-service migrate` runs them on their own).

### Tokens

Every caller has its own bearer token. Only its sha256 is stored, and the plaintext is printed once. Scopes are fixed for each principal (see `src/auth.rs` and DATA_SPEC §4a/§4b).

```sh
./target/release/grow-service token create ahoy --label "aHoy app"
./target/release/grow-service token create botanist
./target/release/grow-service token create trainer                     # Grow Model Trainer
./target/release/grow-service token create ingest:grow01              # adapter that pushes readings/frames for grow01
./target/release/grow-service token create controller:grow01
./target/release/grow-service token create model:qwen-vl --model-version <registered version>
./target/release/grow-service token list
./target/release/grow-service token revoke <token_id>
```

A model token is bound to one `model_version`. Only the token bound to the **active** `qwen_vl` version may call `POST /v1/suggestions`. A token bound to a **shadow** version uses `POST /v1/shadow/suggestions` instead. This is checked on every call, so a promotion or rollback takes effect immediately.

### Settings (environment)

| var | default | meaning |
|---|---|---|
| `DATABASE_URL` | `postgres:///grow?host=$HOME/.local/share/sampai-pg/run&port=5433` | database |
| `GROW_BIND` | `127.0.0.1:8790` | listen address (localhost only by default) |
| `GROW_EVALS_PATH` | `/990ep/ml/evals/evals.jsonl` | Grow Model Trainer's eval and decision lines |
| `GROW_EVALS_POLL_S` | `60` | how often evals.jsonl is re-read (0 = only on `/v1/model-versions/sync`) |
| `GROW_SPLIT_FILE` | `/990ep/ml/datasets/aer/splits/split_assignments.jsonl` | §9 splits, the same file as Sly's label page. If it is missing, no frame counts as test (a warning is logged at startup). The service never writes it. |
| `GROW_CONTROLLER_SEND` | off | stays off. Turning it on still sends nothing |
| `RUST_LOG` | `grow_service=info,warn` | logging |

## Test

```sh
export TEST_DATABASE_URL="postgres:///grow_test?host=$HOME/.local/share/sampai-pg/run&port=5433"   # the default if unset
cargo test                                # 26 integration tests against grow_test
cargo clippy --all-targets -- -D warnings
```

Tests use random device ids, run ids and temp files, so they can be re-run against the same `grow_test` database. Rows in `activity_log` can't be deleted, by design.

## How it behaves (short)

- **Activity log.** Every request except `/health` is appended to `activity_log` before the response goes out. That includes reads, refused calls (401/403/429/409 limits) and unknown routes. Token, secret and password fields in bodies are redacted. A trigger rejects `UPDATE`, `DELETE` and `TRUNCATE` on the table.
  - **Writes are atomic with their log row** (`src/db.rs`). For every non-GET request the middleware opens one transaction and passes it to the handler as `Extension<Tx>`. It then inserts the log row in that transaction and commits.
  - If the log insert or the commit fails, everything rolls back and the caller gets `500 activity_log_failed` with nothing saved. A reduced row recording the failed attempt (no body) is then tried on its own.
  - A write call that ends in a non-2xx answer is rolled back and logged on its own. The exception is approve's limit re-check failure (`keep_writes`), which keeps the move to `rejected_by_limits`.
  - Background jobs commit together with their `server`/`internal` log row.
  - `tests/atomic.rs` forces the log insert to fail, using a NOT VALID CHECK scoped to a random marker, and checks that nothing was persisted.
- **Limit checker (§4a)** runs in order: `not_allowed` → `disabled` (row disabled or device paused) → `current_unknown` (no setpoint readback) → `out_of_range` → `step_too_large` → `cooldown` → `guard_failed` → `another_open`.
  - Sensor guards only use `quality='ok'` rows and, for `ph`/`ec_ms_cm`, only values whose probe isn't flagged. No usable data blocks the suggestion.
  - The history guard blocks a second "more water" change within 48 h and opens a `root_check` alert.
  - Limits are re-checked on approve. A failure returns 409 `{check, guard, measured}` and the suggestion becomes `rejected_by_limits`.
- **Rate limits.** 10 `POST /v1/suggestions` per device per UTC day, and 60 requests per minute per model token. Both return `429` and are logged.
- **Model rollout (§4b)** is driven only by `evals.jsonl`:
  - A training row with `"candidate": true` moves the version from candidate to shadow.
  - `{"event":"promote"}` moves it to active, but only after at least 72 h in shadow and at least 50 shadow answers (`no_change` counts). Its shadow score must also be no worse than the active model's. When no model of that kind is active, it is compared with the base model's shadow run instead: register the base with `POST /v1/model-versions {"base": true}`. With neither, the promotion is refused. The base model is comparison only and never goes live: a promote line for it is refused ("base model is comparison only"), and a database CHECK (`model_versions_base_never_active`) refuses an active base. Only a non-base version whose own evals.jsonl row has `candidate: true` can be promoted. A missing score never lets a model through: if the candidate, the active model or (first promotion) the base model has no scored rows yet, the line is refused and the alert names the missing score (`promotion_gate.missing_scores` in the shadow report). A refused line is recorded once and raises an info alert.
  - `reject` retires the version.
  - `rollback` restores the previous active.
  - Each line acts once. aHoy's `POST /v1/model-versions/{kind}/rollback` is the emergency switch.
- **Shadow runs.** Shadow suggestions get the same checks as real ones, with no side effects. They're compared with what actually happened after 48 h (agreement, refused rate, outcome-weighted score). Test-split frames are excluded from `?trainable=true`, and `GET /v1/frames/{id}` returns `picks_allowed: false` for them.
- **Sensor trust (per probe).** pH is flagged after 14 days without calibration or a check more than 0.2 pH off. EC is flagged after 30 days or a check more than 10 % of the reference off.
  - A flagged probe sets only `ph_quality`/`ec_quality` to `suspect`. The rest of the row stays usable, so a drifted pH probe doesn't block mist guards on temp or water temp.
  - Training reads the view `training_readings` (`GET /v1/readings?trainable=true`), which drops only the flagged value.
  - One warn `sensor_fault` alert per probe says that dosing is paused. Logging a calibration re-evaluates values from that time on.
  - **Dosing pause:** `GET /v1/devices/{id}/sensor-trust` (also readable by `controller:<id>`) returns `auto_ph_dosing_allowed` / `auto_ec_dosing_allowed`. The reservoir firmware must poll it, pause dosing while a flag is false, and pause if it gets no answer for more than 15 min. The service itself never doses or pauses anything.
  - Daily water use is the `daily_water_use` view: drops in `reservoir_level_l` count as use, rises as refills.
- **Ingest** is an HTTP push API. An adapter calls it until we know how the hardware connects.

## Endpoints

Machine-readable list: `api/openapi.json`. Errors are always `{"error": {"code", "message", "params"?}}`.

| method | path | who may call | what |
|---|---|---|---|
| GET | `/health` | none (not logged) | Liveness; says actuation: none |
| POST | `/v1/ingest/readings` | ingest:<device> | Push sensor readings (floored to the minute, mean per minute; range flag per row, pH/EC drift flag per probe) |
| POST | `/v1/ingest/frames` | ingest:<device> | Register frame metadata (path relative to DATA_ROOT, sha256, setup_id?); idempotent |
| POST | `/v1/ingest/mist-events` | ingest:<device> | Push mist/pump events |
| POST | `/v1/ingest/wall-events` | ingest:<device> | Push wall state events |
| POST | `/v1/ingest/setpoints` | ingest:<device>, controller:<device> | Controller READBACK of current setpoints (nothing is written to a controller) |
| GET | `/v1/readings` | read (ahoy, botanist, trainer, models) | Sensor rows ?device_id&since&until&limit; trainable=true reads view training_readings (row-level problems dropped, a flagged pH/EC value nulled) |
| GET | `/v1/frames` | read | Frames ?device_id&since&until; each has split + picks_allowed |
| GET | `/v1/frames/{frame_id}` | read | One frame with split and picks_allowed (false on test days) |
| GET | `/v1/mist-events` | read | Mist events ?device_id&since |
| GET | `/v1/splits` | read | What the server reads from GROW_SPLIT_FILE ?device_id |
| POST | `/v1/grow-contexts` | ahoy | Create a grow context (§1) |
| GET | `/v1/grow-contexts` | read | List grow contexts ?device_id |
| POST | `/v1/labels/drafts` | model (bound version) | Store a model_draft label; its label_id is used by POST /v1/suggestions |
| POST | `/v1/actions` | ahoy | Log a manual action (§4); allow-list changes record the setpoint and supersede an open suggestion |
| GET | `/v1/actions` | read | Actions ?device_id&since |
| POST | `/v1/outcomes` | ahoy, botanist, trainer | Store a §7a outcome row (used by the 48 h shadow comparison) |
| GET | `/v1/limits` | read | Current limits (latest version per species/stage/setting) ?species |
| PUT | `/v1/limits` | ahoy, botanist | New limits version (allow-list settings only) |
| POST | `/v1/suggestions` | model token bound to the ACTIVE qwen_vl version | Propose one change; stored as pending_approval or rejected_by_limits with the failed check |
| GET | `/v1/suggestions` | read (models: own version only) | ?status&batch_id&since&device_id; pending ones carry review{frame,limit,sensor_window,check_now} |
| GET | `/v1/suggestions/{id}` | read (models: own only) | One suggestion |
| GET | `/v1/suggestions/{id}/events` | read (models: own only) | suggestion_events history |
| POST | `/v1/suggestions/{id}/approve` | ahoy | Approve; limits re-checked, 409 {check,guard,measured} on failure. Stays approved (never sent) |
| POST | `/v1/suggestions/{id}/reject` | ahoy | Reject |
| POST | `/v1/suggestions/{id}/send` | ahoy | Always 503 sending_disabled (GROW_CONTROLLER_SEND off by default; no integration exists) |
| POST | `/v1/controller/{device_id}/ack` | controller:<device> | Readback for a SENT suggestion (none exist while sending is disabled -> 409) |
| POST | `/v1/devices/{device_id}/suggestions/pause` | ahoy | Pause: open suggestions expire, new ones are rejected_by_limits/disabled |
| POST | `/v1/devices/{device_id}/suggestions/resume` | ahoy | Resume |
| GET | `/v1/devices/{device_id}/status` | read | Paused flag, current setpoints, open suggestion |
| GET | `/v1/devices/{device_id}/sensor-trust` | read; controller:<device> for its own device | Per probe flagged/state/reason/thresholds/last calibration+check; auto_ph_dosing_allowed, auto_ec_dosing_allowed; dosing.poll_every_s=60, fail_safe_pause_after_s=900 (firmware pauses dosing while false or when unreachable >15 min) |
| GET | `/v1/water-use` | read | daily_water_use rows ?device_id&since |
| GET | `/v1/alerts` | ahoy | ?open=true&device_id&kind |
| POST | `/v1/alerts` | models | Raise info/warn alert (growth_issue|root_check|other) |
| POST | `/v1/alerts/{id}/ack` | ahoy | Ack an alert |
| GET | `/v1/activity` | ahoy | activity_log newest first, ?since&until&principal&outcome&route&target_id&cursor&limit(<=100); returns next_cursor |
| POST | `/v1/model-versions` | trainer | Register a candidate (train_run_id must have a row in evals.jsonl; syncs immediately), or a base model with base=true (straight to shadow; compared against for the first promotion of its kind; never promotable) |
| GET | `/v1/model-versions` | read (not device tokens) | ?kind&status |
| POST | `/v1/model-versions/sync` | trainer, ahoy | Re-read evals.jsonl now (also polled every 60 s) |
| GET | `/v1/model-versions/{name}/events` | read (not device tokens) | model_events for a version |
| POST | `/v1/model-versions/{name}/rollback` | ahoy | Emergency rollback of the active model of kind {name} (qwen_vl|yolo|patchtst) |
| POST | `/v1/shadow/suggestions` | model token bound to a SHADOW version | Would-be suggestion or no_change answer (omit setting/proposed_value); checked like a real one, never shown or sent; every answer counts for the 50-answer gate |
| GET | `/v1/shadow/suggestions` | ahoy, botanist, trainer | ?model_version&since&device_id&trainable=true (drops test-split frames at read time) |
| GET | `/v1/shadow/report` | ahoy, botanist, trainer | ?model_version: agreement, refused rate, outcome score vs active (or vs base when no model is active), gate settings |
| POST | `/v1/calibrations` | ahoy, botanist | Log a calibration or check; re-applies drift rules |
| GET | `/v1/calibrations` | read | ?device_id&probe |

## Not built yet

- Nightly CSV export (00:15 UTC), the local spool file for Postgres outages, and the 5-row write buffer from DATA_SPEC §2 all belong to the hardware adapter/collector. Today ingest writes straight to Postgres.
- The MCP wrapper (`vertical-farm-mcp`). It should call this API with the model's own token and send `X-Grow-Channel: mcp` so its calls are logged with `channel='mcp'`.
- API for human labels and preference pairs. Only model drafts and outcomes have endpoints; Sly's pages still write files for the rest.
- A separate least-privilege database role. The service connects as the cluster owner, so append-only is enforced by the trigger, not by GRANTs.
