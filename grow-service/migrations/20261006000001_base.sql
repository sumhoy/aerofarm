-- DATA_SPEC v0.7 §1–§4: grow contexts, sensor log, mist/wall events, frames, labels, actions, plus two service tables: controller setpoints (read back, never written to a controller)
-- and per-device flags (the §4a pause switch). All timestamps are UTC TIMESTAMPTZ; record ids are UUID v7.

CREATE TABLE grow_contexts (
  context_id     UUID PRIMARY KEY,
  device_id      TEXT NOT NULL,
  zone_id        TEXT,
  plant_id       TEXT,
  species        TEXT NOT NULL CHECK (length(trim(species)) > 0),
  cultivar       TEXT,
  medium         TEXT,
  pot_size_l     NUMERIC(6,2),
  started_at     TIMESTAMPTZ NOT NULL,
  ended_at       TIMESTAMPTZ,
  notes          TEXT,
  created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  CHECK (zone_id IS NOT NULL OR plant_id IS NOT NULL)
);
CREATE INDEX grow_contexts_dev ON grow_contexts(device_id, started_at);

-- §2 + §4b: reservoir level columns and quality_reason
CREATE TABLE sensor_readings (
  device_id           TEXT        NOT NULL,
  ts_utc              TIMESTAMPTZ NOT NULL,       -- floored to the minute by the server
  temp_c              REAL,
  rh_pct              REAL,
  light_lux           REAL,
  light_ppfd          REAL,
  ec_ms_cm            REAL,
  ph                  REAL,
  water_temp_c        REAL,
  mist_pressure_bar   REAL,
  reservoir_level_pct REAL,
  reservoir_level_l   REAL,
  n_samples           SMALLINT    NOT NULL DEFAULT 1,
  quality             TEXT        NOT NULL DEFAULT 'ok' CHECK (quality IN ('ok','suspect','sensor_error')),
  quality_reason      TEXT,                       -- NULL when ok: 'range', 'ph_uncalibrated', 'ec_check_failed', ...
  PRIMARY KEY (device_id, ts_utc)
);

CREATE TABLE mist_events (
  event_id    UUID        PRIMARY KEY,
  device_id   TEXT        NOT NULL,
  kind        TEXT        NOT NULL CHECK (kind IN ('mist_pulse','pump_run','backup_timer_pulse','fault')),
  started_at  TIMESTAMPTZ NOT NULL,
  ended_at    TIMESTAMPTZ,
  detail      JSONB       NOT NULL DEFAULT '{}'
);
CREATE INDEX mist_events_dev_time ON mist_events(device_id, started_at);

CREATE TABLE wall_events (
  device_id   TEXT        NOT NULL,
  ts_utc      TIMESTAMPTZ NOT NULL,
  state       TEXT        NOT NULL CHECK (state IN ('closed_latched','moving','open','unknown')),
  mode        TEXT        CHECK (mode IN ('grow','transplant','harvest')),
  PRIMARY KEY (device_id, ts_utc)
);

CREATE TABLE frames (
  frame_id   UUID        PRIMARY KEY,
  device_id  TEXT        NOT NULL,
  ts_utc     TIMESTAMPTZ NOT NULL,
  path       TEXT        NOT NULL UNIQUE,
  sha256     CHAR(64)    NOT NULL,
  setup_id   TEXT,                                -- v0.6 addendum: camera setup
  UNIQUE (device_id, ts_utc)
);
CREATE INDEX frames_sha ON frames(sha256);

CREATE TABLE labels (
  label_id         UUID        PRIMARY KEY,
  frame_id         UUID        NOT NULL REFERENCES frames(frame_id),
  plant_id         TEXT,
  context_id       UUID        NOT NULL REFERENCES grow_contexts(context_id),
  created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  source           TEXT        NOT NULL CHECK (source IN ('model_draft','human_approved','botanist_checked')),
  parent_label_id  UUID REFERENCES labels(label_id),
  model_version    TEXT,
  reviewer         TEXT,
  growth_stage     TEXT CHECK (growth_stage IN ('seedling','veg','flower','late_flower_flush')),
  stage_tagged_by  TEXT CHECK (stage_tagged_by IN ('ahoy','botanist')),
  usable           BOOLEAN     NOT NULL DEFAULT true,
  example_set      TEXT        NOT NULL DEFAULT 'routine' CHECK (example_set IN ('routine','bad_day')),
  bad_day_category TEXT CHECK (bad_day_category IN ('nutrient_deficiency','overwatering','light_stress','other')),
  answer           JSONB       NOT NULL,
  followup_appeared_after_h SMALLINT CHECK (followup_appeared_after_h BETWEEN 0 AND 48),
  followup_at      TIMESTAMPTZ,
  CHECK (source = 'model_draft' OR (growth_stage IS NOT NULL AND stage_tagged_by IS NOT NULL)),
  CHECK (source <> 'model_draft' OR model_version IS NOT NULL),
  CHECK ((example_set = 'bad_day') = (bad_day_category IS NOT NULL))
);
CREATE INDEX labels_frame ON labels(frame_id);

CREATE TABLE actions (
  action_id     UUID        PRIMARY KEY,
  ts_utc        TIMESTAMPTZ NOT NULL,
  logged_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  device_id     TEXT        NOT NULL,
  zone_id       TEXT,
  plant_id      TEXT,
  actor         TEXT        NOT NULL CHECK (actor IN ('human','automation')),
  action_type   TEXT        NOT NULL CHECK (action_type IN (
                  'nutrient_dose','ph_adjust','reservoir_change','watering_change','misting_change','light_change',
                  'climate_change','prune','thin','transplant','germinate','pest_treatment','harvest','measurement',
                  'stress_induced','other')),
  params        JSONB       NOT NULL DEFAULT '{}',
  reason        TEXT,
  label_id      UUID REFERENCES labels(label_id)
);
CREATE INDEX actions_dev_time ON actions(device_id, ts_utc);

-- §9 split assignments are NOT stored here: grow-service reads the same JSONL file as Sly's label page
-- (GROW_SPLIT_FILE, default /990ep/ml/datasets/aer/splits/split_assignments.jsonl), see src/splits.rs.

-- Current controller setpoints, as READ BACK from the controller or logged by aHoy after a manual change.
-- The service never writes setpoints to a controller.
CREATE TABLE setpoints (
  device_id   TEXT        NOT NULL,
  setting     TEXT        NOT NULL CHECK (setting IN (
                'ec_target_ms_cm','ph_target','air_temp_target_c','rh_target_pct',
                'light_ppfd_target','photoperiod_h','water_temp_target_c','mist_off_s','mist_on_s')),
  ts_utc      TIMESTAMPTZ NOT NULL,
  value       REAL        NOT NULL,
  source      TEXT        NOT NULL CHECK (source IN ('controller_readback','manual')),
  PRIMARY KEY (device_id, setting, ts_utc)
);

CREATE TABLE device_flags (
  device_id          TEXT        PRIMARY KEY,
  suggestions_paused BOOLEAN     NOT NULL DEFAULT false,
  changed_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
  changed_by         TEXT        NOT NULL
);
