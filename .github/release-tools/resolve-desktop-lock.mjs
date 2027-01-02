import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

// Preserve existing registry dependency resolutions unless Cargo needs a change
// to satisfy the newly released Core. Do not regenerate the lock from scratch.
// Resolve in isolation: the Release Please PR receives the complete lockfile.
export function resolveDesktopLock(coreToml, desktopToml, desktopLock, {offline = false} = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'stata-desktop-release-lock-'));
  const files = {
    'Cargo.toml': coreToml,
    'desktop/src-tauri/Cargo.toml': desktopToml,
    'desktop/src-tauri/Cargo.lock': desktopLock,
    'src/lib.rs': '',
    'desktop/src-tauri/src/lib.rs': '',
  };
  try {
    for (const [path, content] of Object.entries(files)) {
      const target = join(dir, path);
      mkdirSync(dirname(target), {recursive: true});
      writeFileSync(target, content);
    }
    const manifest = join(dir, 'desktop/src-tauri/Cargo.toml');
    execFileSync('cargo', ['update','--workspace','--manifest-path',manifest,...(offline ? ['--offline'] : [])],
      {cwd:dir,stdio:['ignore','ignore','inherit']});
    return readFileSync(join(dir,'desktop/src-tauri/Cargo.lock'),'utf8');
  } finally { rmSync(dir,{recursive:true,force:true}); }
}
