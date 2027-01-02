import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { compareVersions, readRelease, readDesktopFeed, tagSha } from './release-state.mjs';

const repo = process.env.GITHUB_REPOSITORY;
const tag = process.argv[2];
const version = tag?.replace(/^desktop-v/, '');
if (tag !== `desktop-v${version}` || !/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Expected a Desktop release tag');
const gh = args => execFileSync('gh', [...args, '--repo', repo], { encoding: 'utf8' });
const release = readRelease(tag);
if (!release || release.draft || release.prerelease) throw new Error(`Expected published ${tag}`);
const manifest = JSON.parse(gh(['release','download',tag,'--pattern','latest.json','--output','-']));
if (manifest.version !== version || !manifest.platforms || !Object.keys(manifest.platforms).length) throw new Error('Invalid Desktop update manifest');
for (const {url, signature} of Object.values(manifest.platforms)) {
  const prefix = `https://github.com/${repo}/releases/download/${tag}/`;
  if (!signature || !url.startsWith(prefix) || !release.assets.some(a => a.name === url.slice(prefix.length))) {
    throw new Error(`Missing or incorrect signed Desktop archive ${url}`);
  }
}
const current = readDesktopFeed();
if (current && compareVersions(current.version, version) >= 0) {
  console.log(`Stable index already at ${current.version}; not changing it to ${version}`);
} else {
  const temp = mkdtempSync(join(tmpdir(), 'desktop-index-'));
  const file = join(temp, 'latest.json');
  try {
    writeFileSync(file, JSON.stringify(manifest, null, 2) + '\n');
    if (readRelease('desktop-latest')) gh(['release','upload','desktop-latest',file,'--clobber']);
    else gh(['release','create','desktop-latest','--target',tagSha(tag),'--prerelease','--latest=false',
      '--title','Desktop automatic updates','--notes','Update metadata for Stata Bridge Desktop.',file]);
  } finally { rmSync(temp, { recursive: true, force: true }); }
}
