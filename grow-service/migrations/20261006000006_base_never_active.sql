-- §4b: the base model is comparison only and never goes live (Grow Model Trainer, 2026-10-06).
ALTER TABLE model_versions
  ADD CONSTRAINT model_versions_base_never_active CHECK (NOT (is_base AND status = 'active'));
