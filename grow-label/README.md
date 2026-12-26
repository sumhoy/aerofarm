# grow-label (v1)

Basil labeling page for the grow pipeline (DATA_SPEC v0.6 §5, BASIL_LABEL_GUIDE v0.1).

- Reads model drafts from `GROW_DRAFTS` (default `/990ep/ml/datasets/aer/drafts/drafts_v2.jsonl`), re-read on every request.
- Serves images by sha256 only (paths listed in the drafts). iPhone photos (HEIC/JPG) are converted once with ImageMagick into `data/cache/`.
- Appends §5 label revisions to `data/labels.jsonl` (gitignored). Latest revision per `image_sha256` wins.
- Stand-in for Rusty's labels API until it exists.

```
npm install
npm run dev     # http://127.0.0.1:5176
npm test
npm run check
```
- Shows the camera setup from `GROW_SETUPS` (default `/990ep/ml/datasets/aer/drafts/setups_v1.jsonl`, keyed by image_sha256). Display only: §5 has no setup field.

## v3 pages
- `/today` — newest camera frame per setup (from the drafts file via `src/lib/server/frames.ts`; swap in the frames API there). Agree saves a human_approved label (stage, and camera health, must be picked while no promoted trained run exists in evals.jsonl). Wrong → label form; the saved fix writes one pick to `data/picks.jsonl` (v0.7 §6 shape). Fix → label form, no pick. Answered cards are remembered per SGT day (`gl.today.<day>` in localStorage).
- `/score` — labels vs 300 / 500 / 2000, camera vs iPhone, variety, bad-day share (aim 25%), picks; baseline row from evals.jsonl (else spot-check constants); trained runs from evals.jsonl.
- Queue order "Least sure first" — disagreements with the newest label of the same setup and SGT day first, then confidence low→high, unknown last. Disabled until a draft has confidence.
- Env: `GROW_EVALS` (default /990ep/ml/evals/evals.jsonl), `GROW_SPLITS` (§9 split_assignments as JSONL {device_id, day_utc, split}; default /990ep/ml/datasets/aer/splits/split_assignments.jsonl, missing = no test days). Test-split frames never get picks (server-side).
- Screenshots: `node scripts/shot-v3.mjs http://127.0.0.1:5176 <dir>`.

## Test split (v4)
- Split file: `/990ep/ml/datasets/aer/splits/split_assignments.jsonl` (frozen, read-only; `GROW_SPLITS` or `GROW_SPLIT_FILE` to override). Photos are looked up by device and UTC day: 42 test, 37 val, 197 train camera photos; iPhone is train.
- Queue order "Test photos first" (test, then val, then the rest) is the default while any test photo is unlabeled; after that the saved order (`gl.order`) applies again. It never overwrites the saved choice.
- Chips: "Test set" and "Val" on the photo; "needs Botanist check" on a labeled test photo (status computed: a test-photo label that isn't `botanist_checked`; no new label field).
- Botanist review export (read-only): `~/grow-share/test_review.md` and `test_review.jsonl` (`GROW_SHARE` to change), one row per test photo. Rewritten on every save to a test photo; rebuild by hand with `node scripts/test-review.ts` or `POST /api/test-review`.
- No copied labels: every save is one label on the one photo it was sent for. The page has no copy/bulk-apply; test photos never get picks.

## Botanist checks (v5)
- Botanist appends verdicts to `~/grow-share/test_review_checks.jsonl` (`GROW_CHECKS` to change); the page only reads it. Row: `{label_id, verdict: ok|fix|unsure, fields? (fix only), note?, checked_by: "botanist", checked_at: ...Z}`. Latest row per label_id wins (by checked_at); bad lines and a missing file are fine.
- A check covers only the label_id it names; saving a newer revision makes the photo "needs Botanist check" again.
- Chips on labeled test photos: Botanist: ok / fix / unsure, or needs Botanist check. On a fix: suggested values next to the current ones, the note, and "Apply suggestions" (fills the form only; Save makes the new revision).
- Filter "Botanist fix" walks the test photos waiting on a fix.
- /score: Gold (Botanist ok on the latest label) of 42 — the only test photos Grow Model Trainer counts as ground truth — and "not yet gold": unsure, waiting on a fix, not checked, not labeled.
- test_review.md/.jsonl carry each label's current verdict and are rewritten on test-photo saves and whenever the checks file changes (noticed on the next page request).

## Compare (v6)
- `/compare`: your saved labels (gold, latest revision) vs one model run, joined on `image_sha256`. Fields: growth stage, health, issues (set of types), advice (action_type), problem within 48 h (likely + type; "not compared" when the label has none), valid output. FAILED answers (`valid:false` or no answer) show `raw_output` and count as mismatches on every field.
- Header: per-field and all-field match counts, "Mismatches only" (mismatch or rule flag), set filter, run picker (adapter or base model).
- Botanist rule checks: (a) 12:00–17:59 SGT frame, wilting in either answer, gold healthy, model not healthy; (b) model asks for more misting/spraying (a `misting_change` that doesn't say less, or advice text asking for more mist/spray) while the file-name temperature is above 28 °C.
- Run files: `/990ep/ml/evals/runs/<run_id>.jsonl` (`GROW_RUNS_DIR`, ':'-separated for several dirs). The line format lives only in `src/lib/server/runs.ts`.
- Dev samples: `samples/runs/SAMPLE_*_dev.jsonl` (made-up answers on real frames; rebuild with `node scripts/make-sample-runs.mjs`). Shown with a SAMPLE tag; `GROW_SAMPLE_RUNS=0` hides them.

### Compare rulings (v7)
- Issues: type-set match; root-rot types (any type containing `root_rot`, e.g. `root_rot_suspected`) must also match severity (highest severity per type).
- Advice: action type AND direction (more/increase vs less/reduce, from the rationale wording). If only one side states a direction it isn't held against it; both words in one text = no direction.
- Problem within 48 h: always "pending" (neutral), excluded from all counts until the follow-up screen fills it in.
- Rule (a): 12:00–17:59 SGT only. Outside it nothing excuses wilting: no flag, and the health mismatch counts.
- Rule (b): hot = air > 28 °C or water > 22 °C, using the hour's max when present. Not flagged when your label itself asks for more mist (e.g. dry roots). Water missing/null/untrusted → "skipped (no water temp)", never a pass.
- Readings come from one place, `src/lib/readings.ts`: `sensors.{air_temp_c,water_temp_c}.{min,max,mean,trusted}` (Rusty's hour-before summaries; max used), then flat `*_max_c` / `*_c` fields, from the run line first, then the label; air falls back to the camera file-name reading (untrusted).
