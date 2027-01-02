import { GitHub, Manifest } from 'release-please';
import { DesktopFollowsCore } from './desktop-follows-core.mjs';
import { resolveDesktopLock } from './resolve-desktop-lock.mjs';
import { execFileSync } from 'node:child_process';

const [owner, repo] = process.env.GITHUB_REPOSITORY.split('/');
const github = await GitHub.create({ owner, repo, defaultBranch: 'main', token: process.env.GH_TOKEN });
const manifest = await Manifest.fromManifest(github, 'main',
  '.github/release-please-config.json', '.github/.release-please-manifest.json');
const plugin = new DesktopFollowsCore(github, 'main', manifest.repositoryConfig);
plugin.resolveLock = resolveDesktopLock;
manifest.plugins.push(plugin);
const prs = await manifest.createPullRequests();
// During migration, an old root-only release PR could otherwise be merged
// separately. Only remove it after the combined successor exists.
if (prs.some(pr => pr.headBranchName === 'release-please--branches--main')) {
  const old = JSON.parse(execFileSync('gh', ['pr', 'list', '--repo', `${owner}/${repo}`,
    '--state', 'open', '--base', 'main', '--head', 'release-please--branches--main--components--stata-bridge',
    '--label', 'autorelease: pending', '--json', 'number,headRefName'], { encoding: 'utf8' }));
  for (const pr of old) {
    if (pr.headRefName !== 'release-please--branches--main--components--stata-bridge') continue;
    execFileSync('gh', ['pr', 'close', String(pr.number), '--repo', `${owner}/${repo}`,
      '--comment', 'Superseded by the coordinated release PR. Core and its bundled Desktop now release together.'], { stdio: 'inherit' });
  }
}
