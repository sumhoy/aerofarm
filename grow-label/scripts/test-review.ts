// Rebuild Botanist's read-only test review export: ~/grow-share/test_review.md + test_review.jsonl (GROW_SHARE to change).
// Run from the repo root: node scripts/test-review.ts   (the page also does this on every save to a test photo)
import { REVIEW_PATHS } from '../src/lib/server/config.ts';
import { writeTestReview } from '../src/lib/server/review.ts';

const r = await writeTestReview(REVIEW_PATHS);
console.log(`test photos ${r.total}, labeled ${r.labeled}, gold ${r.gold}, fix ${r.fix}, unsure ${r.unsure}, waiting ${r.waiting}\n${r.md}\n${r.jsonl}`);
