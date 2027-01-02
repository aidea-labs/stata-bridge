import { execFileSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";

let root;
beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "Desktop release "));
  for (const name of [
    "scripts/update-manifest.mjs",
    "src-tauri/tauri.conf.json",
  ]) {
    const path = join(root, name);
    mkdirSync(join(path, ".."), { recursive: true });
    copyFileSync(new URL("../" + name, import.meta.url), path);
  }
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

function archive(target, suffix, signature = target) {
  const file = join(root, target + suffix);
  writeFileSync(file, target);
  writeFileSync(file + ".sig", signature);
  return target + "=" + file;
}

function build(...args) {
  const dir = execFileSync(
    process.execPath,
    ["scripts/update-manifest.mjs", ...args],
    {
      cwd: root,
      encoding: "utf8",
      stdio: "pipe",
    },
  ).trim();
  const { version, platforms } = JSON.parse(
    readFileSync(join(dir, "latest.json"), "utf8"),
  );
  for (const [target, { signature, url }] of Object.entries(platforms)) {
    const ext = target.startsWith("windows-") ? "-setup.exe" : ".app.tar.gz";
    const name = "stata-bridge-desktop-" + version + "-" + target + ext;
    expect(url).toBe(
      "https://github.com/aidea-labs/stata-bridge/releases/download/desktop-v" +
        version +
        "/" +
        name,
    );
    expect(signature).toBe(target);
    expect(readFileSync(join(dir, name), "utf8")).toBe(target);
  }
  return Object.keys(platforms);
}

test("publishes macOS alone or with two independent Windows installers", () => {
  const mac = ["darwin-aarch64", "darwin-x86_64"];
  const windows = ["windows-x86_64", "windows-aarch64"];
  const apps = mac.map((target) => archive(target, ".app.tar.gz"));
  const installers = windows.map((target) => archive(target, "-setup.exe"));
  expect(build(...apps, ...installers)).toEqual([...mac, ...windows]);
  expect(build(...apps)).toEqual(mac);
});

test("rejects unsigned updates, wrong formats and duplicate Windows entries", () => {
  const target = "windows-x86_64";
  expect(() => build(archive(target, "-setup.exe", ""))).toThrow(
    /Missing update signature/,
  );
  expect(() => build(archive(target, ".app.tar.gz"))).toThrow(
    /Unexpected Tauri archive/,
  );
  const entry = archive(target, "-setup.exe");
  expect(() => build(entry, entry)).toThrow(/duplicate platform/);
});
