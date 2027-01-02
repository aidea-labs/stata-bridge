import { ManifestPlugin } from 'release-please/build/src/plugin.js';
import { parseConventionalCommits } from 'release-please/build/src/commit.js';
import { CargoLock } from 'release-please/build/src/updaters/rust/cargo-lock.js';
import { RawContent } from 'release-please/build/src/updaters/raw-content.js';

// Let Release Please's own strategy decide whether a Core release is warranted.
// Add a Desktop patch change only when it would really propose a Core release.
// The manifest's built-in Merge plugin then puts both versions in ONE PR.
export class DesktopFollowsCore extends ManifestPlugin {
  async preconfigure(strategies, commits, releases) {
    this.coreVersion = releases['.']?.tag.version;
    const core = await strategies['.'].buildReleasePullRequest(
      parseConventionalCommits(commits['.'] ?? []), releases['.'],
    );
    if (core?.version) {
      this.coreVersion = core.version;
      commits.desktop = [
        ...(commits.desktop ?? []),
        {
          sha: commits['.'][0].sha,
          message: `fix(desktop): bundle Core v${core.version}`,
          files: ['desktop/src-tauri/Cargo.lock'],
        },
      ];
    }
    return strategies;
  }

  async run(candidates) {
    const desktop = candidates.find(({ path }) => path === 'desktop');
    if (!desktop) return candidates;
    if (!this.coreVersion || !desktop.pullRequest.version) {
      throw new Error('Cannot synchronize Desktop and Core Cargo.lock without both versions');
    }
    const lockPath = 'desktop/src-tauri/Cargo.lock';
    let updater = new CargoLock(new Map([
      ['stata-bridge-desktop', desktop.pullRequest.version],
      ['stata-bridge', this.coreVersion],
    ]));
    if (this.resolveLock) {
      // Read the exact manifests that the candidate PR will contain, including
      // version updates. Cargo resolves path dependency changes in a temp dir.
      const content = async (path) => {
        const previous = (await this.github.getFileContentsOnBranch(path, this.targetBranch)).parsedContent;
        const update = candidates.flatMap(c => c.pullRequest.updates).find(u => u.path === path);
        return update ? update.updater.updateContent(previous) : previous;
      };
      const coreManifest = candidates.some(c => c.path === '.')
        ? await content('Cargo.toml')
        : (await this.github.getFileContentsOnBranch('Cargo.toml', `v${this.coreVersion}`)).parsedContent;
      updater = new RawContent(this.resolveLock(
        coreManifest, await content('desktop/src-tauri/Cargo.toml'),
        updater.updateContent(await content(lockPath)),
      ));
    }
    desktop.pullRequest.updates.push({
      path: lockPath,
      createIfMissing: false,
      updater,
    });
    return candidates;
  }
}
