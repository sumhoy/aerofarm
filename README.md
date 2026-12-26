# AeroFarm

Home vertical-farm / aeroponic grow platform monorepo.

## Packages

- [`grow-service/`](./grow-service/) — Rust backend API for sensor/frame ingest, bearer-token auth, model version rollout & shadow evaluation, safety limits, and atomic activity logging.
- [`grow-label/`](./grow-label/) — SvelteKit web app for labeling plant frames, reviewing growth/health assessments, and comparing model runs against saved labels.
