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
