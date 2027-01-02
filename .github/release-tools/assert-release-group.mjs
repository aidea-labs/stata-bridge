import { GitHub, Manifest } from 'release-please';
import { pathToFileURL } from 'node:url';

export function assertReleaseGroups(releases) {
  for (const core of releases.filter(r => r.path === '.')) {
    if (!releases.some(r => r.path === 'desktop' && r.sha === core.sha && r.pullRequest.number === core.pullRequest.number)) {
      throw new Error(`Core release ${core.tag} from PR #${core.pullRequest.number} must include a Desktop release from the same PR`);
    }
  }
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [owner, repo] = process.env.GITHUB_REPOSITORY.split('/');
  const github = await GitHub.create({owner,repo,defaultBranch:'main',token:process.env.GH_TOKEN});
  const manifest = await Manifest.fromManifest(github,'main','.github/release-please-config.json','.github/.release-please-manifest.json');
  // This is read-only. Detect an old Core-only release PR before it can make tags.
  assertReleaseGroups(await manifest.buildReleases());
}
