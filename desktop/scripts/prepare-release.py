"""Fail-closed release gate; a manual dispatch without a tag remains a preview."""
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[2]

def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)

def prepare(env, release_view, commit_sha, core_manifest):
    ref = env.get("GITHUB_REF", "")
    event = env.get("GITHUB_EVENT_NAME", "")
    requested = env.get("RELEASE_TAG", "")
    tag = ref.removeprefix("refs/tags/") if ref.startswith("refs/tags/") else ""
    release = bool(requested or (event == "push" and tag.startswith("desktop-v")))
    sign = release or (event == "push" and tag.startswith("desktop-sign-test-"))
    if not release:
        if env.get("CORE_TAG"):
            raise ValueError("Core tag without an approved Desktop release tag")
        return {"release": "false", "sign": str(sign).lower()}
    if requested and requested != tag:
        raise ValueError("Release dispatch must check out its approved Desktop tag")
    desktop_version = json.loads((ROOT / "desktop/package.json").read_text())["version"]
    expected_tag = f"desktop-v{desktop_version}"
    if not re.fullmatch(r"desktop-v\d+\.\d+\.\d+", tag) or tag != expected_tag:
        raise ValueError(f"Expected {expected_tag}, got {tag}")
    # The tag-only write-authorized job checks the server-side draft. This
    # read-only job independently validates its exact immutable SHA.
    if not env.get("APPROVED_DRAFT_SHA") or env["APPROVED_DRAFT_SHA"] != env["GITHUB_SHA"]:
        raise ValueError("Desktop distribution requires a verified approved draft SHA")
    if commit_sha(tag) != env["GITHUB_SHA"]:
        raise ValueError("Desktop tag does not match checkout SHA")
    root_core = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    core_tag = env.get("CORE_TAG") or f"v{root_core}"
    if core_tag != f"v{root_core}":
        raise ValueError("Core tag does not match the Desktop release PR's Core version")
    core = release_view(core_tag)
    if core["isDraft"] or core["isPrerelease"] or release_view("")["tagName"] != core_tag:
        raise ValueError("Desktop may bundle only the latest published stable Core release")
    manifest = core_manifest(core_tag)
    if manifest["announcement_tag"] != core_tag or not any(
        r["app_name"] == "stata-bridge" and r["app_version"] == root_core for r in manifest["releases"]
    ):
        raise ValueError("Core manifest version mismatch")
    tauri = json.loads((ROOT / "desktop/src-tauri/tauri.conf.json").read_text())
    cargo = tomllib.loads((ROOT / "desktop/src-tauri/Cargo.toml").read_text())
    locked = tomllib.loads((ROOT / "desktop/src-tauri/Cargo.lock").read_text())
    versions = {package["name"]: package["version"] for package in locked["package"]
                if package["name"] in {"stata-bridge", "stata-bridge-desktop"}}
    if tauri["version"] != desktop_version or cargo["package"]["version"] != desktop_version or versions != {
        "stata-bridge": root_core, "stata-bridge-desktop": desktop_version
    }:
        raise ValueError("Desktop package, Tauri and Cargo.lock versions disagree")
    return {"release": "true", "sign": "true", "core_version": root_core, "core_sha": commit_sha(core_tag)}

if __name__ == "__main__":
    repo = os.environ["GITHUB_REPOSITORY"]
    outputs = prepare(
        os.environ,
        lambda tag: json.loads(gh("release", "view", *([tag] if tag else []), "--repo", repo,
                                 "--json", "isDraft,isPrerelease,tagName")),
        lambda tag: gh("api", f"repos/{repo}/commits/{tag}", "--jq", ".sha").strip(),
        lambda tag: json.loads(gh("release", "download", tag, "--repo", repo,"--pattern", "dist-manifest.json", "--output", "-")),
    )
    with open(os.environ["GITHUB_OUTPUT"], "a") as f:
        for key, value in outputs.items():
            print(f"{key}={value}", file=f)
