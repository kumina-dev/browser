// Usage: node scripts/ubo-scriptlets.mjs 1.77.4
// Converts uBlock Origin's scriptlets at that release tag into adblock-rust resources:
// src-tauri/resources/ubo-scriptlets.json, plus uBO's license and what was left out in
// src-tauri/resources/ubo-scriptlets.LICENSE.txt.
//
// uBO's scriptlets are ES modules, which adblock-rust can't read; importing them here gives
// each one's function source. WebView2 has no isolated worlds, so the ones uBO runs in an
// ISOLATED world run in the page's own world too, like the rest.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

// adblock-rust's PermissionMask bit for `requiresTrust`; lists allowed to use it get it too.
const TRUSTED = 1;
const OUT = "src-tauri/resources";

const tag = process.argv[2];
if (!tag) {
  console.error("Usage: node scripts/ubo-scriptlets.mjs <uBO release tag>");
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "ubo-"));
try {
  const response = await fetch(`https://codeload.github.com/gorhill/uBlock/tar.gz/refs/tags/${tag}`);
  if (!response.ok) throw new Error(`uBO ${tag}: HTTP ${response.status}`);
  writeFileSync(join(dir, "ubo.tgz"), Buffer.from(await response.arrayBuffer()));
  execFileSync("tar", ["-xzf", "ubo.tgz"], { cwd: dir });
  const root = join(dir, `uBlock-${tag}`);

  const { builtinScriptlets } = await import(
    pathToFileURL(join(root, "src/js/resources/scriptlets.js")).href
  );
  const resources = builtinScriptlets.map((s) => ({
    name: s.name,
    aliases: s.aliases ?? [],
    kind: { mime: s.name.endsWith(".fn") ? "fn/javascript" : "application/javascript" },
    content: Buffer.from(s.fn.toString()).toString("base64"),
    ...(s.dependencies?.length && { dependencies: s.dependencies }),
    ...(s.requiresTrust && { permission: TRUSTED }),
  }));

  writeFileSync(join(OUT, "ubo-scriptlets.json"), JSON.stringify(resources));
  writeFileSync(
    join(OUT, "ubo-scriptlets.LICENSE.txt"),
    [
      `ubo-scriptlets.json is converted from uBlock Origin ${tag} (https://github.com/gorhill/uBlock),`,
      "src/js/resources, by scripts/ubo-scriptlets.mjs. uBlock Origin is licensed under the GPLv3,",
      "below.",
      "",
      readFileSync(join(root, "LICENSE.txt"), "utf8"),
    ].join("\n"),
  );
  console.log(`${resources.length} resources written`);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
