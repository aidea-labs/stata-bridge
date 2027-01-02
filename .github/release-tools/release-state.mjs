import { execFileSync, spawnSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { setTimeout as pause } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const semver = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
export function compareVersions(a, b) {
  if (!semver.test(a) || !semver.test(b)) throw new Error(`Invalid stable version: ${a}, ${b}`);
  const aa = a.split('.').map(Number), bb = b.split('.').map(Number);
  for (let i = 0; i < 3; ++i) if (aa[i] !== bb[i]) return Math.sign(aa[i] - bb[i]);
  return 0;
}
const gh = (args) => execFileSync('gh', args, { encoding: 'utf8' });
const repo = () => process.env.GITHUB_REPOSITORY;
// 404 is expected for 0.1.0 before the first Desktop release. Other API errors
// must fail closed rather than silently suppressing the requested release.
export function readRelease(tag) {
  const r = spawnSync('gh', ['api', `repos/${repo()}/releases/tags/${tag}`], { encoding: 'utf8' });
  if (r.status === 0) return JSON.parse(r.stdout);
  // Some GitHub API responses omit drafts from name-based lookups. A
  // write-authorized release job can see its drafts via the release list.
  if (/HTTP 404/.test(r.stderr)) {
    const pages = JSON.parse(gh(['api','--paginate','--slurp',`repos/${repo()}/releases?per_page=100`]));
    return pages.flat().find(release => release.tag_name === tag);
  }
  throw new Error(`Cannot read release ${tag}: ${r.stderr}`);
}
function readManifest() {
  const file = JSON.parse(gh(['api', `repos/${repo()}/contents/.github/.release-please-manifest.json?ref=main`]));
  return JSON.parse(Buffer.from(file.content, 'base64').toString('utf8'));
}
export const tagSha = (tag) => gh(['api', `repos/${repo()}/commits/${tag}`, '--jq', '.sha']).trim();
export const readCoreManifest = (tag) => JSON.parse(gh(['release','download',tag,'--repo',repo(),'--pattern','dist-manifest.json','--output','-']));
export function readDesktopFeed() {
  const feed = readRelease('desktop-latest');
  if (!feed?.assets.some(a => a.name === 'latest.json')) return undefined;
  return JSON.parse(gh(['release','download','desktop-latest','--repo',repo(),'--pattern','latest.json','--output','-']));
}
export function resolvePlan(versions, read = readRelease, sha = tagSha, readFeed = readDesktopFeed) {
  if (!semver.test(versions['.']) || !semver.test(versions.desktop)) throw new Error('Expected stable Core and Desktop versions');
  const coreTag = `v${versions['.']}`, desktopTag = `desktop-v${versions.desktop}`;
  const core = read(coreTag), desktop = read(desktopTag);
  if (!core || core.prerelease || desktop?.prerelease) throw new Error('Expected stable Core and Desktop releases');
  const corePending = core.draft;
  if (corePending && (!desktop || !desktop.draft || sha(coreTag) !== sha(desktopTag))) {
    throw new Error('Core draft has no matching Desktop draft at the same release commit; merge only the coordinated release PR');
  }
  // The first Desktop publication failed before packaging. Preserve the
  // historical approved tag and empty private draft while proposing 0.2.1.
  // Do not skip any other tag, a draft with assets, or a paired pending Core.
  const superseded = desktopTag === 'desktop-v0.2.0' && desktop?.draft && !corePending &&
    sha(desktopTag) === '5873addcbaed15d33ccb80e5a6009b6d8034aa68' && desktop.assets?.length === 0;
  const desktopPending = !!desktop?.draft && !superseded;
  let repairIndex = false;
  if (desktop && !desktop.draft) {
    const feed = readFeed();
    repairIndex = !feed || compareVersions(feed.version, versions.desktop) < 0;
  }
  return { core_tag: coreTag, desktop_tag: desktopTag, core_pending: corePending,
    desktop_pending: desktopPending, repair_index: repairIndex };
}
export function coreReady(tag, read = readRelease, manifest = readCoreManifest) {
  const core = read(tag);
  if (!core || core.draft || core.prerelease || !core.assets.some(a => a.name === 'dist-manifest.json')) return false;
  const m = manifest(tag);
  if (m.announcement_tag !== tag || !m.releases.some(r => r.app_name === 'stata-bridge' && `v${r.app_version}` === tag)) {
    throw new Error(`Core dist manifest does not describe ${tag}`);
  }
  return true;
}
export function feedReady(tag, read = readRelease, readFeed = readDesktopFeed) {
  const release = read(tag), feed = readFeed();
  return !!release && !release.draft && !release.prerelease && !!feed &&
    compareVersions(feed.version, tag.replace(/^desktop-v/, '')) >= 0;
}
async function waitFor(check, tag) {
  for (let i = 0; i < 170; ++i) {
    if (check(tag)) { console.log(`${tag} ready`); return; }
    console.log(`Waiting for ${tag} publication`);
    await pause(30_000);
  }
  throw new Error(`${tag} did not finish publication; retry from the main Release workflow`);
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, tag] = process.argv.slice(2);
  if (command === 'plan') {
    const plan = resolvePlan(readManifest());
    console.log(plan);
    for (const [key, value] of Object.entries(plan)) appendFileSync(process.env.GITHUB_OUTPUT, `${key}=${value}\n`);
  } else if (command === 'wait-core') await waitFor(coreReady, tag);
  else if (command === 'wait-desktop') await waitFor(feedReady, tag);
  else throw new Error(`Unknown release operation ${command}`);
}
