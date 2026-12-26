-- DATA_SPEC v0.7 §4b: model registry, model events, API tokens (bound to a model version for models),
-- §7a outcomes (read by the shadow comparison), shadow suggestions.

CREATE TABLE model_versions (
  model_version   TEXT        PRIMARY KEY,
  kind            TEXT        NOT NULL CHECK (kind IN ('qwen_vl','yolo','patchtst')),
  adapter_path    TEXT        NOT NULL,
  dataset_sha256  CHAR(64)    NOT NULL CHECK (dataset_sha256 ~ '^[0-9a-f]{64}$'),
  train_run_id    TEXT        NOT NULL UNIQUE,
  status          TEXT        NOT NULL CHECK (status IN ('candidate','shadow','active','retired','rolled_back')),
  previous_active TEXT        REFERENCES model_versions(model_version),
  registered_by   TEXT        NOT NULL,
  registered_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
  shadow_since    TIMESTAMPTZ,
  active_since    TIMESTAMPTZ,
  ended_at        TIMESTAMPTZ
);
CREATE UNIQUE INDEX model_versions_one_active ON model_versions(kind) WHERE status = 'active';

CREATE TABLE model_events (
  event_id          UUID        PRIMARY KEY,
  ts_utc            TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
  model_version     TEXT        NOT NULL REFERENCES model_versions(model_version),
  from_status       TEXT,
  to_status         TEXT,
  actor             TEXT        NOT NULL CHECK (actor IN ('trainer','ahoy','server')),
  source            TEXT        NOT NULL CHECK (source IN ('evals_jsonl','api','server')),
  evals_line_sha256 CHAR(64)    UNIQUE,
  result            TEXT        NOT NULL CHECK (result IN ('applied','refused')),
  detail            JSONB       NOT NULL DEFAULT '{}'
);
CREATE INDEX model_events_version ON model_events(model_version, ts_utc);

CREATE TABLE api_tokens (
  token_id      UUID        PRIMARY KEY,
  principal     TEXT        NOT NULL CHECK (principal ~ '^(ahoy|botanist|trainer|(model|controller|ingest):[a-z0-9][a-z0-9_-]*)$'),
  scopes        TEXT[]      NOT NULL,
  model_version TEXT        REFERENCES model_versions(model_version),
  token_sha256  CHAR(64)    NOT NULL UNIQUE,
  label         TEXT,
  created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
  revoked_at    TIMESTAMPTZ,
  CHECK (model_version IS NULL OR principal LIKE 'model:%')
);

CREATE TABLE outcomes (
  outcome_id        UUID        PRIMARY KEY,
  label_id          UUID        NOT NULL REFERENCES labels(label_id),
  action_id         UUID REFERENCES actions(action_id),
  followed          TEXT        NOT NULL CHECK (followed IN ('yes','partial','no')),
  window_start      TIMESTAMPTZ NOT NULL,
  window_end        TIMESTAMPTZ NOT NULL,
  before_frame_id   UUID        NOT NULL REFERENCES frames(frame_id),
  after_frame_id    UUID        NOT NULL REFERENCES frames(frame_id),
  health_before     TEXT        NOT NULL,
  health_after      TEXT        NOT NULL,
  issues_resolved   SMALLINT    NOT NULL DEFAULT 0,
  issues_new        SMALLINT    NOT NULL DEFAULT 0,
  in_range_pct      REAL,
  growth_score      SMALLINT CHECK (growth_score BETWEEN -2 AND 2),
  scored_by         TEXT        NOT NULL CHECK (scored_by IN ('ahoy','botanist','auto')),
  scored_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
  reward            REAL        NOT NULL CHECK (reward BETWEEN -1 AND 1),
  notes             TEXT
);
CREATE INDEX outcomes_window ON outcomes(window_start);

CREATE TABLE shadow_suggestions (
  shadow_id         UUID        PRIMARY KEY,
  model_version     TEXT        NOT NULL REFERENCES model_versions(model_version),
  created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
  device_id         TEXT        NOT NULL,
  zone_id           TEXT,
  frame_id          UUID        NOT NULL REFERENCES frames(frame_id),
  prompt_sha256     CHAR(64)    NOT NULL,
  window_start      TIMESTAMPTZ NOT NULL,
  window_end        TIMESTAMPTZ NOT NULL,
  answer            JSONB       NOT NULL,
  setting           TEXT,
  current_value     REAL,
  proposed_value    REAL,
  model_reason      TEXT,
  limit_id          UUID        REFERENCES limits(limit_id),
  would_status      TEXT        NOT NULL CHECK (would_status IN ('no_change','pending_approval','rejected_by_limits')),
  limit_violation   TEXT        CHECK (limit_violation IN
                      ('not_allowed','out_of_range','step_too_large','cooldown','guard_failed','another_open','current_unknown','disabled')),
  check_detail      JSONB       NOT NULL DEFAULT '{}',
  split             TEXT        NOT NULL CHECK (split IN ('train','val','test','unassigned')),
  compared_at       TIMESTAMPTZ,
  agreement         TEXT        CHECK (agreement IN ('agree','disagree')),
  matched_action_id UUID        REFERENCES actions(action_id),
  outcome_reward    REAL,
  row_score         REAL,
  CHECK ((would_status = 'rejected_by_limits') = (limit_violation IS NOT NULL)),
  CHECK ((setting IS NULL) = (would_status = 'no_change')),
  UNIQUE NULLS NOT DISTINCT (model_version, frame_id, zone_id)
);
CREATE INDEX shadow_suggestions_version ON shadow_suggestions(model_version, created_at);
