// Usage: node scripts/changelog-section.mjs 0.2.0
// Prints that version's CHANGELOG.md section without its heading. Exits 1 if it's missing or empty.
import { readFileSync } from "node:fs";

const version = process.argv[2];
const lines = readFileSync("CHANGELOG.md", "utf8").split(/\r?\n/);
const start = lines.findIndex((line) => line.startsWith(`## ${version} `));
if (!version || start === -1) {
  console.error(`CHANGELOG.md has no section for ${version}`);
  process.exit(1);
}

const end = lines.findIndex((line, i) => i > start && line.startsWith("## "));
const body = lines
  .slice(start + 1, end === -1 ? undefined : end)
  .join("\n")
  .trim();
if (!body) {
  console.error(`CHANGELOG.md's section for ${version} is empty`);
  process.exit(1);
}
console.log(body);
