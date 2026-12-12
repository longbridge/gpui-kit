import { afterAll, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

const directory = mkdtempSync(join(tmpdir(), "gpui-pin-test-"));
afterAll(() => rmSync(directory, { recursive: true, force: true }));

test("rejects a floating string-form gpui-pre dependency", () => {
  const manifest = join(directory, "Cargo.toml");
  writeFileSync(
    manifest,
    '[workspace.dependencies]\ngpui-pre-gpui = { package = "gpui-pre-gpui", version = "=1.2.3" }\ngpui-pre = "0.3"\n',
  );
  const result = spawnSync("bun", ["script/check-gpui-pin.ts", manifest], {
    cwd: join(import.meta.dir, "../.."),
    encoding: "utf8",
  });
  expect(result.status).not.toBe(0);
});

test("rejects a floating object-form gpui-pre dependency without package", () => {
  const manifest = join(directory, "without-package.Cargo.toml");
  writeFileSync(
    manifest,
    '[workspace.dependencies]\ngpui-pre-gpui = { package = "gpui-pre-gpui", version = "=1.2.3" }\ngpui-pre = { version = "0.3" }\n',
  );
  const result = spawnSync("bun", ["script/check-gpui-pin.ts", manifest], {
    cwd: join(import.meta.dir, "../.."),
    encoding: "utf8",
  });
  expect(result.status).not.toBe(0);
});

test("accepts the official GPUI family pinned exactly", () => {
  const manifest = join(directory, "official.Cargo.toml");
  writeFileSync(
    manifest,
    [
      "[workspace.dependencies]",
      'gpui = { version = "=0.3.0" }',
      'gpui_platform = { package = "gpui_platform", version = "=0.3.0" }',
      'gpui_apple = { package = "gpui_platform_apple", version = "=0.3.0" }',
      'gpui_web = { package = "gpui_platform_web", version = "=0.3.0" }',
      'sum-tree = { package = "gpui_sum_tree", version = "=0.3.0" }',
      "",
    ].join("\n"),
  );
  const result = spawnSync("bun", ["script/check-gpui-pin.ts", manifest], {
    cwd: join(import.meta.dir, "../.."),
    encoding: "utf8",
  });
  expect(result.stderr).toBe("");
  expect(result.status).toBe(0);
});

test("rejects an official GPUI family member pinned to a different release", () => {
  const manifest = join(directory, "mixed.Cargo.toml");
  writeFileSync(
    manifest,
    [
      "[workspace.dependencies]",
      'gpui = { version = "=0.3.0" }',
      'gpui_platform = { package = "gpui_platform", version = "=0.3.1" }',
      'gpui_apple = { package = "gpui_platform_apple", version = "=0.3.0" }',
      'gpui_web = { package = "gpui_platform_web", version = "=0.3.0" }',
      'sum-tree = { package = "gpui_sum_tree", version = "=0.3.0" }',
      "",
    ].join("\n"),
  );
  const result = spawnSync("bun", ["script/check-gpui-pin.ts", manifest], {
    cwd: join(import.meta.dir, "../.."),
    encoding: "utf8",
  });
  expect(result.status).not.toBe(0);
});
