-- DATA_SPEC v0.7 §4b sensor trust: probe calibrations and checks, daily water use.

CREATE TABLE calibration_events (
  calibration_id   UUID        PRIMARY KEY,
  device_id        TEXT        NOT NULL,
  probe            TEXT        NOT NULL CHECK (probe IN ('ph','ec','water_temp','level')),
  kind             TEXT        NOT NULL CHECK (kind IN ('calibration','check')),
  ts_utc           TIMESTAMPTZ NOT NULL,
  reference_values JSONB       NOT NULL,
  measured_before  REAL,
  measured_after   REAL,
  offset_value     REAL,
  slope            REAL,
  passed           BOOLEAN,
  performed_by     TEXT        NOT NULL CHECK (performed_by IN ('ahoy','botanist')),
  notes            TEXT,
  logged_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
  CHECK (kind = 'calibration' OR (reference_values ? 'ref' AND measured_before IS NOT NULL))
);
CREATE INDEX calibration_events_dev ON calibration_events(device_id, probe, ts_utc);

-- Per UTC day: drops in reservoir_level_l between consecutive ok readings are water use; rises are refills.
CREATE VIEW daily_water_use AS
WITH x AS (
  SELECT device_id, ts_utc,
         reservoir_level_l - lag(reservoir_level_l) OVER (PARTITION BY device_id ORDER BY ts_utc) AS d
  FROM sensor_readings
  WHERE quality = 'ok' AND reservoir_level_l IS NOT NULL
)
SELECT device_id,
       (ts_utc AT TIME ZONE 'UTC')::date                      AS day_utc,
       COALESCE(sum(-d) FILTER (WHERE d < 0), 0)::float8      AS water_use_l,
       COALESCE(sum(d)  FILTER (WHERE d > 0), 0)::float8      AS refill_l,
       count(*)                                               AS n_readings
FROM x
GROUP BY 1, 2;
