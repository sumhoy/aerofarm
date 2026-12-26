-- DATA_SPEC v0.7 §4a: limits (allow-list) with the lettuce starting values, suggestions + events,
-- alerts, append-only activity_log.

CREATE TABLE limits (
  limit_id        UUID        PRIMARY KEY,
  species         TEXT        NOT NULL,
  growth_stage    TEXT        NOT NULL CHECK (growth_stage IN ('seedling','veg','flower','late_flower_flush','any')),
  setting         TEXT        NOT NULL CHECK (setting IN (
                    'ec_target_ms_cm','ph_target','air_temp_target_c','rh_target_pct',
                    'light_ppfd_target','photoperiod_h','water_temp_target_c',
                    'mist_off_s','mist_on_s')),
  min_value       REAL        NOT NULL,
  max_value       REAL        NOT NULL,
  max_step        REAL        NOT NULL CHECK (max_step > 0),
  cooldown_min    INTEGER     NOT NULL CHECK (cooldown_min >= 0),
  apply_tolerance REAL        NOT NULL,
  guards          JSONB       NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(guards) = 'array'),
  enabled         BOOLEAN     NOT NULL DEFAULT true,
  version         INTEGER     NOT NULL,
  set_by          TEXT        NOT NULL CHECK (set_by IN ('ahoy','botanist')),
  set_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
  CHECK (min_value <= max_value),
  UNIQUE (species, growth_stage, setting, version)
);

-- Lettuce, stage 'any', confirmed by Botanist 2026-10-02; mist rows approved by aHoy 2026-10-06 (§4a table).
INSERT INTO limits (limit_id, species, growth_stage, setting, min_value, max_value, max_step, cooldown_min, apply_tolerance, guards, version, set_by) VALUES
 ('0199b8e0-0000-7000-8000-000000000001','lettuce','any','ec_target_ms_cm',     1.2, 1.6, 0.1, 1440, 0.05, '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000002','lettuce','any','ph_target',           5.8, 6.2, 0.1,  720, 0.05, '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000003','lettuce','any','air_temp_target_c',  20,  24,   0.5,  360, 0.3,  '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000004','lettuce','any','rh_target_pct',      60,  75,   5,    360, 2,    '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000005','lettuce','any','light_ppfd_target', 200, 250,  10,   1440, 5,    '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000006','lettuce','any','water_temp_target_c',18,  24,   0.5,  720, 0.3,  '[]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000007','lettuce','any','photoperiod_h',      14,  18,   1,   4320, 0,
   '[{"applies_to":"increase","metric":"temp_c","agg":"max","window_min":60,"op":">","value":24,"reason":"long days plus heat push lettuce to bolt"}]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000008','lettuce','any','mist_off_s',        120, 360,  30,   1440, 0,
   '[{"applies_to":"increase","metric":"temp_c","agg":"max","window_min":60,"op":">","value":28,"reason":"longer gaps in heat dry the roots"},
     {"applies_to":"increase","metric":"water_temp_c","agg":"max","window_min":60,"op":">","value":24,"reason":"warm water plus longer gaps raises dry-root and root-rot risk"},
     {"kind":"history","applies_to":"more_water","lookback_h":48,"previous":"more_water","on_block":"alert_root_check","reason":"repeated shortening means check roots first"}]', 1, 'botanist'),
 ('0199b8e0-0000-7000-8000-000000000009','lettuce','any','mist_on_s',           2,   5,   0.5, 1440, 0,
   '[{"applies_to":"decrease","metric":"temp_c","agg":"max","window_min":60,"op":">","value":28,"reason":"shorter pulses in heat dry the roots"},
     {"applies_to":"decrease","metric":"water_temp_c","agg":"max","window_min":60,"op":">","value":24,"reason":"warm water plus less water raises dry-root and root-rot risk"},
     {"kind":"history","applies_to":"more_water","lookback_h":48,"previous":"more_water","on_block":"alert_root_check","reason":"repeated shortening means check roots first"}]', 1, 'botanist');

CREATE TABLE suggestions (
  suggestion_id    UUID        PRIMARY KEY,
  device_id        TEXT        NOT NULL,
  zone_id          TEXT,
  batch_id         UUID        NOT NULL,
  created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  model_version    TEXT        NOT NULL,
  label_id         UUID        NOT NULL REFERENCES labels(label_id),
  frame_id         UUID        NOT NULL REFERENCES frames(frame_id),
  prompt_sha256    CHAR(64)    NOT NULL,
  window_start     TIMESTAMPTZ NOT NULL,
  window_end       TIMESTAMPTZ NOT NULL,
  setting          TEXT        NOT NULL,      -- raw: non-allow-list keys are stored and rejected as not_allowed
  current_value    REAL,
  proposed_value   REAL        NOT NULL,
  model_reason     TEXT        NOT NULL,
  limit_id         UUID        REFERENCES limits(limit_id),
  limit_violation  TEXT        CHECK (limit_violation IN
                     ('not_allowed','out_of_range','step_too_large','cooldown','guard_failed','another_open','current_unknown','disabled')),
  check_detail     JSONB       NOT NULL DEFAULT '{}',   -- guards with measured values at the last check
  status           TEXT        NOT NULL CHECK (status IN
                     ('rejected_by_limits','pending_approval','approved','rejected','expired','sent','applied','not_applied')),
  approval_deadline TIMESTAMPTZ,
  decided_by       TEXT        CHECK (decided_by IN ('ahoy')),
  decided_at       TIMESTAMPTZ,
  decision_reason  TEXT,
  sent_at          TIMESTAMPTZ,
  ack_deadline     TIMESTAMPTZ,
  applied_at       TIMESTAMPTZ,
  applied_value    REAL,
  not_applied_reason TEXT      CHECK (not_applied_reason IN
                     ('no_ack','controller_refused','readback_out_of_tolerance','controller_offline','superseded_by_manual')),
  action_id        UUID        REFERENCES actions(action_id),
  CHECK ((status = 'rejected_by_limits') = (limit_violation IS NOT NULL)),
  CHECK (status NOT IN ('approved','rejected','sent','applied','not_applied') OR decided_at IS NOT NULL),
  CHECK (status <> 'applied' OR (applied_at IS NOT NULL AND applied_value IS NOT NULL AND action_id IS NOT NULL)),
  CHECK (status <> 'not_applied' OR not_applied_reason IS NOT NULL)
);
CREATE UNIQUE INDEX suggestions_one_open ON suggestions(device_id)
  WHERE status IN ('pending_approval','approved','sent');
CREATE INDEX suggestions_batch ON suggestions(batch_id);
CREATE INDEX suggestions_dev_time ON suggestions(device_id, created_at);

CREATE TABLE suggestion_events (
  suggestion_id UUID        NOT NULL REFERENCES suggestions(suggestion_id),
  ts_utc        TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
  from_status   TEXT,
  to_status     TEXT        NOT NULL,
  actor         TEXT        NOT NULL CHECK (actor IN ('model','server','ahoy','controller')),
  detail        JSONB       NOT NULL DEFAULT '{}',
  PRIMARY KEY (suggestion_id, ts_utc, to_status)
);

ALTER TABLE actions ADD COLUMN suggestion_id UUID REFERENCES suggestions(suggestion_id);

CREATE TABLE alerts (
  alert_id      UUID        PRIMARY KEY,
  device_id     TEXT        NOT NULL,          -- 'system' for alerts not tied to one device (model rollout)
  zone_id       TEXT,
  created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
  raised_by     TEXT        NOT NULL,
  kind          TEXT        NOT NULL CHECK (kind IN ('root_check','growth_issue','sensor_fault','mist_gap','other')),
  severity      TEXT        NOT NULL CHECK (severity IN ('info','warn','critical')),
  message       TEXT        NOT NULL,
  frame_id      UUID        REFERENCES frames(frame_id),
  suggestion_id UUID        REFERENCES suggestions(suggestion_id),
  detail        JSONB       NOT NULL DEFAULT '{}',  -- service addition, e.g. {"probe": "ph", "reason": "ph_uncalibrated"}
  acked_by      TEXT        CHECK (acked_by IN ('ahoy')),
  acked_at      TIMESTAMPTZ,
  ack_note      TEXT
);
CREATE INDEX alerts_open ON alerts(device_id, created_at) WHERE acked_at IS NULL;

CREATE TABLE activity_log (
  log_id         UUID        PRIMARY KEY,
  ts_utc         TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
  principal      TEXT        NOT NULL,
  channel        TEXT        NOT NULL CHECK (channel IN ('api','mcp','internal')),
  method         TEXT        NOT NULL,
  route          TEXT        NOT NULL,
  target_id      TEXT,
  request        JSONB       NOT NULL DEFAULT '{}',
  status_code    SMALLINT    NOT NULL,
  outcome        TEXT        NOT NULL CHECK (outcome IN ('ok','refused_scope','refused_rate','refused_limits','invalid','error')),
  detail         JSONB       NOT NULL DEFAULT '{}'
);
CREATE INDEX activity_log_time ON activity_log(ts_utc);
CREATE INDEX activity_log_principal ON activity_log(principal, ts_utc);

-- Append-only: UPDATE, DELETE and TRUNCATE are rejected (this also binds superusers; only
-- session_replication_role = replica or dropping the trigger gets around it).
CREATE FUNCTION activity_log_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'activity_log is append-only (% refused)', TG_OP;
END $$;
CREATE TRIGGER activity_log_no_update_delete BEFORE UPDATE OR DELETE ON activity_log
  FOR EACH ROW EXECUTE FUNCTION activity_log_append_only();
CREATE TRIGGER activity_log_no_truncate BEFORE TRUNCATE ON activity_log
  FOR EACH STATEMENT EXECUTE FUNCTION activity_log_append_only();
