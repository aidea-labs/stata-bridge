import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Manifest, Errors } from 'release-please';
import { DesktopFollowsCore } from './desktop-follows-core.mjs';
import { assertReleaseGroups } from './assert-release-group.mjs';
import { compareVersions, resolvePlan, coreReady, feedReady } from './release-state.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const rootFile = path => readFileSync(root + path, 'utf8');
const files = (path) => {
  const parsedContent = rootFile(path);
  return { parsedContent, content: Buffer.from(parsedContent).toString('base64'), sha: 'a'.repeat(40) };
};
const SHA = '0'.repeat(40);
const commit = (n, message, files) => ({ sha: String(n).repeat(40), message, files });
async function proposed(changes, versions={'.':'1.0.0','desktop':'0.1.0'}, merged) {
  const scm = {
    repository: { owner: 'aidea-labs', repo: 'stata-bridge', defaultBranch: 'main' },
    async getFileContentsOnBranch(path) {
      if (path === '.github/.release-please-manifest.json') {
        return { parsedContent: JSON.stringify(versions), sha: SHA };
      }
      try { return files(path); }
      catch (err) { if (err.code !== 'ENOENT') throw err; throw new Errors.FileNotFoundError(path, 'main'); }
    },
    async getFileJson(path) { return JSON.parse((await this.getFileContentsOnBranch(path)).parsedContent); },
    async *releaseIterator() {
      yield { tagName: `v${versions['.']}`, sha: SHA };
      yield { tagName: `desktop-v${versions.desktop}`, sha: SHA };
    },
    async *mergeCommitIterator() {
      yield* changes;
      yield commit(0, 'chore: release last versions', ['Cargo.toml','desktop/package.json']);
    },
    async *tagIterator() {},
    async *pullRequestIterator() { if (merged) yield merged; },
  };
  const manifest = await Manifest.fromManifest(scm, 'main', '.github/release-please-config.json', '.github/.release-please-manifest.json');
  if (merged) return manifest.buildReleases();
  manifest.plugins.push(new DesktopFollowsCore(scm, 'main', manifest.repositoryConfig));
  return manifest.buildPullRequests();
}
function apply(pr, path, original=rootFile(path)) {
  const update=pr.updates.find(u => u.path === path);
  assert.ok(update, `missing ${path}`);
  return update.updater.updateContent(original);
}
function versionsOf(pr) { return JSON.parse(apply(pr,'.github/.release-please-manifest.json',JSON.stringify({'.':'1.0.0',desktop:'0.1.0'}))); }
function assertDesktopVersions(pr, desktop, core) {
  assert.equal(JSON.parse(apply(pr,'desktop/package.json')).version,desktop);
  assert.equal(JSON.parse(apply(pr,'desktop/src-tauri/tauri.conf.json')).version,desktop);
  assert.match(apply(pr,'desktop/src-tauri/Cargo.toml'),new RegExp(`version = "${desktop.replaceAll('.','\\.')}"`));
  const lock=apply(pr,'desktop/src-tauri/Cargo.lock');
  assert.ok(lock.includes(`name = "stata-bridge-desktop"\nversion = "${desktop}"`));
  assert.ok(lock.includes(`name = "stata-bridge"\nversion = "${core}"`));
}
test('Core-only fix proposes one coordinated release PR; Desktop increments patch', async () => {
  const result=await proposed([commit(1,'fix(core): resolve execution bug',['src/lib.rs'])]);
  assert.equal(result.length,1); const [pr]=result;
  assert.equal(pr.headRefName,'release-please--branches--main');
  assert.deepEqual(versionsOf(pr),{'.':'1.0.1',desktop:'0.1.1'});
  assertDesktopVersions(pr,'0.1.1','1.0.1');
  assert.ok(apply(pr,'Cargo.toml').includes('version = "1.0.1"'));
  assert.ok(pr.body.toString().includes('bundle Core v1.0.1'));
});
test('Desktop-only feature never bumps Core', async () => {
  const [pr]=await proposed([commit(1,'feat(desktop): new setting',['desktop/src/App.tsx','.github/workflows/desktop-release.yml'])]);
  assert.deepEqual(versionsOf(pr),{'.':'1.0.0',desktop:'0.2.0'});
  assert.equal(pr.updates.some(u=>u.path==='Cargo.toml'),false);
  assertDesktopVersions(pr,'0.2.0','1.0.0');
});
test('Recovery fix proposes Desktop 0.2.1 without changing existing Core 1.1.0', async () => {
  const [pr]=await proposed([commit(1,'fix(desktop): verify draft access',['desktop/scripts/prepare-release.py','.github/workflows/desktop-release.yml'])],{'.':'1.1.0',desktop:'0.2.0'});
  const versions=JSON.parse(apply(pr,'.github/.release-please-manifest.json',JSON.stringify({'.':'1.1.0',desktop:'0.2.0'})));
  assert.deepEqual(versions,{'.':'1.1.0',desktop:'0.2.1'});
  assert.equal(pr.updates.some(u=>u.path==='Cargo.toml'),false);
  assertDesktopVersions(pr,'0.2.1','1.1.0');
});
test('Mixed changes preserve each independent semver and release atomically', async () => {
  const [pr]=await proposed([commit(2,'feat(core): add command',['src/lib.rs']),commit(1,'feat(desktop): new setting',['desktop/src/App.tsx'])]);
  assert.deepEqual(versionsOf(pr),{'.':'1.1.0',desktop:'0.2.0'});
  assertDesktopVersions(pr,'0.2.0','1.1.0');
});
test('A Core chore or no new changes does not trigger a new Desktop version', async () => {
  assert.deepEqual(await proposed([commit(1,'chore: update tooling',['src/lib.rs'])]),[]);
  assert.deepEqual(await proposed([]),[]);
});
const published={draft:false,prerelease:false,assets:[{name:'dist-manifest.json'}]};
const draft={draft:true,prerelease:false,assets:[]};
const plan = (core, desktop, feed, shas={}) => resolvePlan({'.':'1.1.0',desktop:'0.2.0'},
  tag => tag.startsWith('desktop-v') ? desktop : core, tag => shas[tag] ?? SHA, () => feed);
test('Core draft and Desktop draft dispatch once from the same SHA', () => {
  assert.deepEqual(plan(draft,draft),{core_tag:'v1.1.0',desktop_tag:'desktop-v0.2.0',core_pending:true,desktop_pending:true,repair_index:false});
  assert.throws(()=>plan(draft,draft,undefined,{'desktop-v0.2.0':'other'}),/same release commit/);
  assert.throws(()=>plan(draft,undefined),/no matching Desktop draft/);
});
test('Core already public: retry only Desktop; published Desktop only repairs stale index', () => {
  assert.equal(plan(published,draft).core_pending,false);
  assert.equal(plan(published,draft).desktop_pending,true);
  assert.equal(plan(published,published,{version:'0.1.9'}).repair_index,true);
  assert.equal(plan(published,published,{version:'0.2.0'}).repair_index,false);
  assert.equal(plan(published,published,{version:'0.3.0'}).repair_index,false);
  assert.equal(compareVersions('0.10.0','0.9.2'),1);
});
test('Only the exact unshipped empty Desktop 0.2.0 draft is superseded after Core is public', () => {
  const oldSha='5873addcbaed15d33ccb80e5a6009b6d8034aa68';
  assert.equal(plan(published,draft,undefined,{'desktop-v0.2.0':oldSha}).desktop_pending,false);
  assert.equal(plan(published,{...draft,assets:[{name:'installer'}]},undefined,{'desktop-v0.2.0':oldSha}).desktop_pending,true);
  assert.equal(plan(published,draft).desktop_pending,true);
  assert.equal(plan(draft,draft,undefined,{'desktop-v0.2.0':oldSha,'v1.1.0':oldSha}).desktop_pending,true);
  const newer=resolvePlan({'.':'1.1.0',desktop:'0.2.1'},tag=>tag.startsWith('desktop-v')?draft:published,()=>oldSha,()=>undefined);
  assert.equal(newer.desktop_pending,true);
});
test('Desktop dispatch waits for published matching Core dist manifest; index waits for published Desktop', () => {
  assert.equal(coreReady('v1.1.0',()=>draft), false);
  assert.throws(()=>coreReady('v1.1.0',()=>published,()=>({announcement_tag:'v1.0.0'})), /does not describe/);
  assert.equal(coreReady('v1.1.0',()=>published,()=>({announcement_tag:'v1.1.0',releases:[{app_name:'stata-bridge',app_version:'1.1.0'}]})),true);
  assert.equal(feedReady('desktop-v0.2.0',()=>draft,()=>({version:'0.2.0'})),false);
  assert.equal(feedReady('desktop-v0.2.0',()=>published,()=>({version:'0.1.0'})),false);
  assert.equal(feedReady('desktop-v0.2.0',()=>published,()=>({version:'0.2.0'})),true);
});

test('Actual merged grouped PR yields vCore and desktop-vDesktop tags at one SHA', async () => {
  const [pr]=await proposed([commit(1,'fix(core): avoid stale bundle',['src/lib.rs'])]);
  const merged={number:123,title:pr.title.toString(),body:pr.body.toString(),headBranchName:pr.headRefName,
    baseBranchName:'main',sha:'f'.repeat(40),labels:['autorelease: pending'],files:[]};
  const releases=await proposed([],undefined,merged);
  assert.deepEqual(releases.map(r=>[r.path,r.tag.toString(),r.sha,r.draft,r.makeLatest]),[
    ['.','v1.0.1',merged.sha,true,undefined],['desktop','desktop-v0.1.1',merged.sha,true,false]
  ]);
  assert.doesNotThrow(()=>assertReleaseGroups(releases));
  assert.throws(()=>assertReleaseGroups(releases.slice(0,1)),/must include a Desktop/);
});
test('Actual merged Desktop-only PR creates just Desktop tag, never Core', async () => {
  const [pr]=await proposed([commit(1,'fix(desktop): improve panel',['desktop/src/App.tsx'])]);
  const merged={number:124,title:pr.title.toString(),body:pr.body.toString(),headBranchName:pr.headRefName,
    baseBranchName:'main',sha:'f'.repeat(40),labels:['autorelease: pending'],files:[]};
  const releases=await proposed([],undefined,merged);
  assert.deepEqual(releases.map(r=>r.tag.toString()),['desktop-v0.1.1']);
});

test('Retry does not dispatch an already running official workflow for the same tag', async () => {
  const { alreadyRunning } = await import('./dispatch-release.mjs');
  const runs = [{headBranch:'desktop-v0.2.0',event:'workflow_dispatch',status:'in_progress'}];
  assert.equal(alreadyRunning(runs,'desktop-v0.2.0'),true);
  assert.equal(alreadyRunning(runs,'desktop-v0.2.1'),false);
  assert.equal(alreadyRunning([{...runs[0],status:'completed'}],'desktop-v0.2.0'),false);
});
test('Cargo resolver updates the two local packages without needing a registry', async () => {
  const { resolveDesktopLock } = await import('./resolve-desktop-lock.mjs');
  const rootManifest = '[package]\nname="stata-bridge"\nversion="1.0.1"\nedition="2024"\n';
  const desktopManifest = '[package]\nname="stata-bridge-desktop"\nversion="0.1.1"\nedition="2024"\n[dependencies]\nstata-bridge={path="../.."}\n';
  const lock = 'version = 4\n\n[[package]]\nname = "stata-bridge"\nversion = "1.0.0"\n\n[[package]]\nname = "stata-bridge-desktop"\nversion = "0.1.0"\ndependencies = [\n "stata-bridge",\n]\n';
  const resolved = resolveDesktopLock(rootManifest,desktopManifest,lock,{offline:true});
  assert.ok(resolved.includes('name = "stata-bridge"\nversion = "1.0.1"'));
  assert.ok(resolved.includes('name = "stata-bridge-desktop"\nversion = "0.1.1"'));
});
