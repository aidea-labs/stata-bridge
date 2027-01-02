import { execFileSync } from "node:child_process";
import { copyFileSync, writeFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const dest = join(root, "desktop/src-tauri/bundled-core");
const host = execFileSync("rustc", ["--print", "host-tuple"], {
  encoding: "utf8",
}).trim();
const desktopTarget = process.env.TAURI_ENV_TARGET_TRIPLE || host;
const windows = desktopTarget.includes("-windows-");
// Stata for Windows ships x64 DLLs, so its worker must be x64 even on Windows 11 ARM.
const triple = windows
  ? desktopTarget.replace(/^aarch64-/, "x86_64-")
  : desktopTarget;
const target = triple !== host ? triple : undefined;
const { target_directory, packages } = JSON.parse(
  execFileSync(
    "cargo",
    ["metadata", "--locked", "--no-deps", "--format-version=1"],
    { cwd: root },
  ),
);
const { version } = packages.find((pkg) => pkg.name === "stata-bridge");
execFileSync(
  "cargo",
  [
    "build",
    "--locked",
    "--release",
    "--bins",
    ...(target ? ["--target", target] : []),
  ],
  { cwd: root, stdio: "inherit" },
);

for (const name of ["stata-cli", "stata-mcp", "stata-worker"]) {
  const filename = windows ? name + ".exe" : name;
  // Never ship a stale binary from the previous target.
  rmSync(join(dest, windows ? name : name + ".exe"), { force: true });
  const binary = join(dest, filename);
  copyFileSync(
    join(target_directory, target ?? "", "release", filename),
    binary,
  );

  // Tauri copies these as resources. Sign the copies before it seals the app.
  const identity = process.env.APPLE_SIGNING_IDENTITY;
  if (triple.endsWith("-apple-darwin") && identity && identity !== "-") {
    const options = [
      "--force",
      "--sign",
      identity,
      "--timestamp",
      "--options",
      "runtime",
    ];
    if (name === "stata-worker") {
      options.push(
        "--entitlements",
        join(dest, "../worker.entitlements.plist"),
      );
    }
    execFileSync("/usr/bin/codesign", [...options, binary], {
      stdio: "inherit",
    });
  }
}
writeFileSync(join(dest, "version"), version);
