// Regenerate only the macOS bundle icon with "node scripts/macos-icon.mjs".
import { execFileSync } from "node:child_process";
import {
  copyFileSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = fileURLToPath(new URL("../", import.meta.url));
const logo = readFileSync(join(desktop, "../assets/logo.svg"), "utf8");
const out = mkdtempSync(join(tmpdir(), "stata-bridge-icon-"));

// The 824 pt white tile sits inside a transparent 1024 pt canvas.
// Keep the original SVG viewBox so the mark scales without changing its proportions.
const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <defs>
    <filter id="shadow" x="-15%" y="-15%" width="130%" height="130%">
      <feGaussianBlur stdDeviation="10"/>
    </filter>
    <path id="tile" d="M 360 100 H 664
      C 759 100 804 108 847 139 C 901 178 924 227 924 360
      V 664 C 924 797 901 846 847 885 C 804 916 759 924 664 924
      H 360 C 265 924 220 916 177 885 C 123 846 100 797 100 664
      V 360 C 100 227 123 178 177 139 C 220 108 265 100 360 100 Z"/>
  </defs>
  <use href="#tile" y="10" fill="#000" opacity=".18" filter="url(#shadow)"/>
  <use href="#tile" fill="#fff"/>
  ${logo.replace(/<svg\b[^>]*>/, (tag) => tag.replace(/ (width|height)="[^"]*"/g, "").replace(">", ' x="160" y="160" width="704" height="704">'))}
</svg>`;

try {
  const input = join(out, "macos.svg");
  writeFileSync(input, svg);
  execFileSync("pnpm", ["exec", "tauri", "icon", input, "--output", out], {
    cwd: desktop,
  });
  copyFileSync(
    join(out, "icon.icns"),
    join(desktop, "src-tauri/icons/icon.icns"),
  );
} finally {
  rmSync(out, { recursive: true, force: true });
}
