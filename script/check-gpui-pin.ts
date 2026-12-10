#!/usr/bin/env bun
/**
 * Keep the official runtime family and the snapshot compatibility family
 * separately aligned. Published Kit manifests carry these exact requirements.
 * Run: bun script/check-gpui-pin.ts [path/to/Cargo.toml]
 */
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

const manifestPath = process.argv[2] ?? join(resolve(import.meta.dir, ".."), "Cargo.toml");
const manifest = Bun.TOML.parse(readFileSync(manifestPath, "utf8")) as {
  workspace?: { dependencies?: Record<string, string | { package?: string; version?: string }> };
};
const deps = Object.entries(manifest.workspace?.dependencies ?? {}).map(([alias, spec]) =>
  typeof spec === "string"
    ? { alias, pkg: alias, version: spec }
    : { alias, pkg: spec.package ?? alias, version: spec.version },
);

const official = [
  "gpui",
  "gpui_platform",
  "gpui_platform_apple",
  "gpui_platform_web",
  "gpui_sum_tree",
  "gpui_http_client",
];
const requiredSnapshots = ["gpui-pre-macros", "gpui-pre-reqwest-client", "gpui-pre-http-client"];
const errors: string[] = [];

for (const pkg of [...official, ...requiredSnapshots]) {
  if (!deps.some((dep) => dep.pkg === pkg)) errors.push(`missing the exact pin for ${pkg}`);
}

function checkFamily(label: string, members: typeof deps) {
  const versions = new Set<string>();
  for (const { alias, pkg, version } of members) {
    if (version === undefined || !/^=\d+\.\d+\.\d+$/.test(version)) {
      errors.push(`${alias} must pin ${pkg} to an exact =x.y.z release`);
    } else if (pkg !== "gpui-pre-reqwest") {
      // The separately published reqwest fork has its own version line.
      versions.add(version);
    }
  }
  if (versions.size > 1) {
    errors.push(`${label} pins disagree: ${[...versions].join(", ")}`);
  }
}

checkFamily("Official GPUI", deps.filter((dep) => official.includes(dep.pkg)));
checkFamily("Snapshot compatibility", deps.filter((dep) => dep.pkg.startsWith("gpui-pre")));

for (const pkg of ["gpui-pre", "gpui-pre-platform", "gpui-pre-apple", "gpui-pre-web"]) {
  if (deps.some((dep) => dep.pkg === pkg)) errors.push(`legacy GPUI runtime pin: ${pkg}`);
}

if (errors.length > 0) {
  for (const error of errors) console.error(`::error file=Cargo.toml::${error}`);
  process.exit(1);
}
console.log("Cargo.toml pins the official GPUI and snapshot compatibility families exactly");
