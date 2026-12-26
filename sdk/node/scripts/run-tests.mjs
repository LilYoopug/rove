// Runs the test files of the named suites (unit, live) with node:test,
// against the built package (run `npm run build` first).
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
if (!existsSync(join(root, "dist", "esm", "index.js"))) {
  console.error("run-tests: build first (npm run build)");
  process.exit(1);
}
const suites = process.argv.slice(2);
const files = [];
for (const s of suites.length ? suites : ["unit"]) {
  const dir = join(root, "tests", s);
  for (const f of readdirSync(dir).sort()) if (/\.test\.(mjs|cjs|js)$/.test(f)) files.push(join(dir, f));
}
const [major, minor] = process.versions.node.split(".").map(Number);
const spec = major > 18 || (major === 18 && minor >= 15) ? ["--test-reporter=spec"] : [];
const args = ["--test", ...spec, ...(process.env.TEST_CONCURRENCY ? [`--test-concurrency=${process.env.TEST_CONCURRENCY}`] : []), ...files];
const r = spawnSync(process.execPath, args, { stdio: "inherit", cwd: root });
process.exit(r.status ?? 1);
