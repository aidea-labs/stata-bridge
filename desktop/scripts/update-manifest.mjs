// Pass the signed Tauri archives for this release as target=path pairs.
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const base = fileURLToPath(new URL("../src-tauri/", import.meta.url));
const { version, plugins } = JSON.parse(
  readFileSync(join(base, "tauri.conf.json"), "utf8"),
);
const output = join(base, "target", "desktop-update", version);
const platforms = {};
const inputs = process.argv.slice(2);
if (!inputs.length)
  throw new Error(
    "Expected a signed archive, e.g. darwin-aarch64=path/to/Desktop.app.tar.gz",
  );
mkdirSync(output, { recursive: true });
for (const input of inputs) {
  const split = input.indexOf("=");
  const target = input.slice(0, split);
  const path = input.slice(split + 1);
  if (!/^(darwin|linux)-(aarch64|x86_64)$/.test(target) || platforms[target])
    throw new Error("Invalid or duplicate platform");
  const suffix = target.startsWith("darwin") ? "app.tar.gz" : "AppImage";
  if (!path.endsWith("." + suffix)) throw new Error("Unexpected Tauri archive");
  const signature = readFileSync(path + ".sig", "utf8").trim();
  if (!signature) throw new Error("Missing update signature");
  const name = `stata-bridge-desktop-${version}-${target}.${suffix}`;
  copyFileSync(path, join(output, name));
  platforms[target] = {
    signature,
    url: new URL(name, plugins.updater.endpoints[0]).href,
  };
}
writeFileSync(
  join(output, "latest.json"),
  JSON.stringify({ version, platforms }, null, 2) + "\n",
);
console.log(output);
