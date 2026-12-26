// Builds dist/esm (ES modules) and dist/cjs (CommonJS), each with its .d.ts
// files and a package.json that says which module system it is.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const tsc = join(root, "node_modules", "typescript", "bin", "tsc");
if (!existsSync(tsc)) {
  console.error("build: TypeScript isn't installed here; run npm install (or npm ci) first");
  process.exit(1);
}
rmSync(join(root, "dist"), { recursive: true, force: true });
for (const config of ["tsconfig.esm.json", "tsconfig.cjs.json"]) {
  execFileSync(process.execPath, [tsc, "-p", join(root, config)], { stdio: "inherit", cwd: root });
}
writeFileSync(join(root, "dist", "esm", "package.json"), JSON.stringify({ type: "module" }) + "\n");
writeFileSync(join(root, "dist", "cjs", "package.json"), JSON.stringify({ type: "commonjs" }) + "\n");
for (const f of ["dist/esm/cli.js", "dist/cjs/cli.js"]) {
  if (existsSync(join(root, f))) chmodSync(join(root, f), 0o755);
}
console.log("built dist/esm and dist/cjs");
