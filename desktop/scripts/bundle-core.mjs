import { execFileSync } from "node:child_process";
import { copyFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const dest = join(root, "desktop/src-tauri/bundled-core");
const host = execFileSync("rustc", ["--print", "host-tuple"], {
  encoding: "utf8",
}).trim();
const triple = process.env.TAURI_ENV_TARGET_TRIPLE;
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
  copyFileSync(
    join(target_directory, target ?? "", "release", name),
    join(dest, name),
  );
}
writeFileSync(join(dest, "version"), version);
