# Coordinated Core and Desktop releases

Release Please still manages independent versions and tags (`v1.x.x` and
`desktop-v0.x.x`). Its pinned library is the same version used by the official
action (17.13.1). The small `DesktopFollowsCore` plugin adds a Desktop patch
change whenever the normal Core strategy proposes a release, and the built-in
manifest merger opens one release PR. For Desktop-only changes it leaves the
Core version unchanged. Desktop features/breaking changes retain their normal
semantic version bump. The plugin resolves and synchronizes the nested Desktop
Cargo lock using Cargo before proposing the PR.

Merge that generated release PR to authorize the release. The official Release
Please action creates both approved drafts and tags. The orchestration checks
that paired tags point at the same commit and publishes Core's cargo-dist assets
first. Desktop then uses the exact published Core tag's source and lockfile,
checks the versions in both installers, and publishes to the existing Desktop
draft. This also applies to Desktop-only releases: they use the latest released
Core, not unreleased changes on `main`. The stable Desktop update manifest never
takes over GitHub's Core `latest` release and cannot go backwards.

The first coordinated run replaces the old root-only Release Please PR. Do not
merge an old `release-please--branches--main--components--stata-bridge` PR after
this configuration lands; the preflight rejects any unpaired Core release and
the next successful coordinated PR generation closes the superseded bot PR.

- On an ordinary push to `main`, the pipeline opens/updates the next release PR.
- On the merge of a release PR, it distributes its approved tags. Neither the
  dependency plugin nor the PR workflow merges anything automatically.
- `Release and publish` manual dispatch on `main` with `resume=false` only runs
  tests. With `resume=true`, it resumes previously approved releases/drafts,
  skips already-public artifacts, waits for any active tagged build and repairs
  the Desktop index if needed. It will not open or publish an unapproved tag.
- `Desktop release` manual dispatch without `release_tag` is still a preview.
  Actual publication requires an approved draft, the matching Desktop tag/SHA,
  and a published Core release. The signing credentials and existing
  `DESKTOP_WINDOWS_ENABLED` distribution gate remain in effect.

Local checks: `npm ci --ignore-scripts && npm test` in this directory;
`python3 -B desktop/scripts/test_prepare_release.py` from repository root
(Python 3.11+). The release configuration pull-request check uses no publishing
credentials and the fixtures never create GitHub releases.

The initial `desktop-v0.2.0` draft was never distributed: its read-only prepare
job could not see the GitHub draft. The exact empty draft is superseded by
`desktop-v0.2.1`; the old tag and draft remain intact and private. A separate
tag-only verification job checks draft visibility using the minimum required
GitHub write permission, passes the verified commit SHA, and never writes to
the repository. Preview, build and validation jobs keep read-only permissions;
existing signing environment restrictions are unchanged.
