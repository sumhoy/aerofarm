-- DATA_SPEC v0.7 §4b follow-up (Botanist, Grow Model Trainer, 2026-10-06):
-- per-probe trust for pH and EC, a training view that drops only the flagged metric, and base models.

-- A flagged pH or EC probe now marks only ITS value suspect. Row `quality` keeps whole-row problems
-- (range, sensor_error); drift lives in ph_quality / ec_quality (NULL when that value is NULL).
ALTER TABLE sensor_readings
  ADD COLUMN ph_quality        TEXT CHECK (ph_quality IN ('ok','suspect')),
  ADD COLUMN ph_quality_reason TEXT CHECK (ph_quality_reason IN ('ph_uncalibrated','ph_check_failed')),
  ADD COLUMN ec_quality        TEXT CHECK (ec_quality IN ('ok','suspect')),
  ADD COLUMN ec_quality_reason TEXT CHECK (ec_quality_reason IN ('ec_uncalibrated','ec_check_failed')),
  ADD CHECK ((ph_quality = 'suspect') = (ph_quality_reason IS NOT NULL)),
  ADD CHECK ((ec_quality = 'suspect') = (ec_quality_reason IS NOT NULL));

-- move existing drift flags from the row to the probe
UPDATE sensor_readings SET
  ph_quality = CASE WHEN ph IS NULL THEN NULL WHEN quality_reason LIKE '%ph\_%' THEN 'suspect' ELSE 'ok' END,
  ph_quality_reason = CASE WHEN ph IS NOT NULL AND quality_reason LIKE '%ph\_check\_failed%' THEN 'ph_check_failed'
                           WHEN ph IS NOT NULL AND quality_reason LIKE '%ph\_uncalibrated%' THEN 'ph_uncalibrated' END,
  ec_quality = CASE WHEN ec_ms_cm IS NULL THEN NULL WHEN quality_reason LIKE '%ec\_%' THEN 'suspect' ELSE 'ok' END,
  ec_quality_reason = CASE WHEN ec_ms_cm IS NOT NULL AND quality_reason LIKE '%ec\_check\_failed%' THEN 'ec_check_failed'
                           WHEN ec_ms_cm IS NOT NULL AND quality_reason LIKE '%ec\_uncalibrated%' THEN 'ec_uncalibrated' END;
UPDATE sensor_readings SET quality = 'ok', quality_reason = NULL
WHERE quality = 'suspect' AND (quality_reason LIKE 'ph\_%' OR quality_reason LIKE 'ec\_%');

-- What training exports read: whole-row problems drop the row; a flagged probe drops only its value.
CREATE VIEW training_readings AS
SELECT device_id, ts_utc, temp_c, rh_pct, light_lux, light_ppfd,
       CASE WHEN ec_quality = 'ok' THEN ec_ms_cm END AS ec_ms_cm,
       CASE WHEN ph_quality = 'ok' THEN ph END       AS ph,
       water_temp_c, mist_pressure_bar, reservoir_level_pct, reservoir_level_l, n_samples,
       ph_quality, ec_quality
FROM sensor_readings
WHERE quality = 'ok';

-- Base models (Grow Model Trainer): the un-tuned model of a kind, run in shadow so the FIRST promotion of
-- that kind (no active model yet) has something to beat. A base has no training run or dataset.
ALTER TABLE model_versions
  ADD COLUMN is_base BOOLEAN NOT NULL DEFAULT false,
  ALTER COLUMN dataset_sha256 DROP NOT NULL,
  ADD CHECK (is_base OR dataset_sha256 IS NOT NULL);
CREATE UNIQUE INDEX model_versions_one_base ON model_versions(kind) WHERE is_base AND status IN ('candidate','shadow','active');
