// Usage: node scripts/bump-version.mjs 0.2.0
import { readFileSync, writeFileSync } from "node:fs";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  console.error("Usage: node scripts/bump-version.mjs <major.minor.patch>");
  process.exit(1);
}

function edit(path, from, to) {
  const text = readFileSync(path, "utf8");
  const next = text.replace(from, to);
  if (next === text && !text.includes(to)) throw new Error(`No version found in ${path}`);
  writeFileSync(path, next);
}

edit("package.json", /"version": "[^"]+"/, `"version": "${version}"`);
edit("package-lock.json", /("name": "browser",\s*"version": )"[^"]+"/g, `$1"${version}"`);
edit("src-tauri/tauri.conf.json", /"version": "[^"]+"/, `"version": "${version}"`);
edit("src-tauri/Cargo.toml", /^version = "[^"]+"/m, `version = "${version}"`);
edit("src-tauri/Cargo.lock", /(name = "browser"\nversion = )"[^"]+"/, `$1"${version}"`);

console.log(`Version set to ${version}`);
