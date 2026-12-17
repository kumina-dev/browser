// Usage: node scripts/bump-version.mjs 0.2.0
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  console.error("Usage: node scripts/bump-version.mjs <major.minor.patch>");
  process.exit(1);
}

function edit(path, from, to) {
  const text = readFileSync(path, "utf8");
  if (text.search(from) === -1) throw new Error(`No version found in ${path}`);
  writeFileSync(path, text.replace(from, to));
}

edit("package.json", /"version": "[^"]+"/, `"version": "${version}"`);
edit("package-lock.json", /("name": "browser",\s*"version": )"[^"]+"/g, `$1"${version}"`);
edit("src-tauri/tauri.conf.json", /"version": "[^"]+"/, `"version": "${version}"`);
edit("src-tauri/Cargo.toml", /^version = "[^"]+"/m, `version = "${version}"`);
edit("src-tauri/Cargo.lock", /(name = "browser"\r?\nversion = )"[^"]+"/, `$1"${version}"`);

console.log(`Version set to ${version}`);

// Draft a CHANGELOG.md section from the commits since the last "Version X.Y.Z" commit.
function git(...args) {
  return execFileSync("git", args, { encoding: "utf8" }).trim();
}

const changelog = readFileSync("CHANGELOG.md", "utf8");
const heading = `## ${version} `;
if (changelog.split(/\r?\n/).some((line) => line.startsWith(heading))) {
  console.log(`CHANGELOG.md already has ${version}`);
} else {
  const last = git("log", "-1", "--format=%H", "--grep=^Version [0-9]");
  const range = last ? [`${last}..HEAD`] : [];
  const subjects = git("log", "--no-merges", "--reverse", "--format=%s", ...range)
    .split("\n")
    .filter((s) => s && !/^Version \d/.test(s));

  const now = new Date();
  const date = [now.getFullYear(), now.getMonth() + 1, now.getDate()]
    .map((n) => String(n).padStart(2, "0"))
    .join("-");
  const eol = changelog.includes("\r\n") ? "\r\n" : "\n";
  const section = [`## ${version} (${date})`, "", ...subjects.map((s) => `- ${s}`), "", ""].join(eol);

  // New sections go above the newest one, or at the end if there are none yet.
  const at = changelog.search(/^## /m);
  const next =
    at === -1
      ? changelog.replace(/(\r?\n)*$/, eol + eol) + section
      : changelog.slice(0, at) + section + changelog.slice(at);
  writeFileSync("CHANGELOG.md", next.replace(/(\r?\n)+$/, eol));
  console.log(`CHANGELOG.md: drafted ${version} from ${subjects.length} commits, edit it before committing`);
}
