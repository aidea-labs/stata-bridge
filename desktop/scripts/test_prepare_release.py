import importlib.util
import json
import tomllib
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("gate", Path(__file__).with_name("prepare-release.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

DESKTOP = json.loads((gate.ROOT / "desktop/package.json").read_text())["version"]
CORE = tomllib.loads((gate.ROOT / "Cargo.toml").read_text())["package"]["version"]
DESKTOP_TAG = f"desktop-v{DESKTOP}"
CORE_TAG = f"v{CORE}"

class ReleaseGateTests(unittest.TestCase):
    def setup(self):
        return dict(GITHUB_REF=f"refs/tags/{DESKTOP_TAG}", GITHUB_EVENT_NAME="workflow_dispatch",
                    RELEASE_TAG=DESKTOP_TAG, CORE_TAG=CORE_TAG, GITHUB_SHA="desktop-sha",
                    APPROVED_DRAFT_SHA="desktop-sha")

    @staticmethod
    def release_view(tag):
        return dict(tagName=tag or CORE_TAG, isDraft=tag == DESKTOP_TAG, isPrerelease=False)

    @staticmethod
    def core_manifest(tag):
        return dict(announcement_tag=tag, releases=[dict(app_name="stata-bridge", app_version=CORE)])

    @staticmethod
    def sha(tag):
        return "desktop-sha" if tag.startswith("desktop-") else "core-sha"

    def test_preview_does_not_touch_release_api(self):
        def unexpected(*args):
            raise AssertionError("preview contacted release API")
        self.assertEqual(gate.prepare(dict(GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/feat/desktop"),
                                      unexpected, unexpected, unexpected), {"release":"false", "sign":"false"})

    def test_exact_published_core_selected(self):
        result=gate.prepare(self.setup(), self.release_view, self.sha, self.core_manifest)
        self.assertEqual(result, {"release":"true", "sign":"true", "core_sha":"core-sha", "core_version":CORE})

    def test_missing_or_mismatched_draft_verification_rejected(self):
        for approval in ("", "other-sha"):
            env=self.setup(); env["APPROVED_DRAFT_SHA"]=approval
            with self.assertRaisesRegex(ValueError, "verified approved draft SHA"):
                gate.prepare(env,self.release_view,self.sha,self.core_manifest)

    def test_read_only_prepare_never_queries_desktop_draft(self):
        def release_view(tag):
            if tag == DESKTOP_TAG:
                raise AssertionError("read-only preparation must not query a draft")
            return self.release_view(tag)
        self.assertEqual(gate.prepare(self.setup(),release_view,self.sha,self.core_manifest)["release"],"true")

    def test_stale_core_or_mismatched_ref_rejected(self):
        env=self.setup(); env["CORE_TAG"]="v999.0.0"
        with self.assertRaisesRegex(ValueError, "Core tag does not match"):
            gate.prepare(env,self.release_view,self.sha,self.core_manifest)
        env=self.setup(); env["GITHUB_REF"]="refs/heads/main"
        with self.assertRaisesRegex(ValueError, "approved Desktop tag"):
            gate.prepare(env,self.release_view,self.sha,self.core_manifest)

    def test_unpublished_or_nonlatest_core_rejected(self):
        def release_view(tag):
            result=self.release_view(tag)
            if tag == CORE_TAG: result["isDraft"]=True
            return result
        with self.assertRaisesRegex(ValueError, "latest published stable"):
            gate.prepare(self.setup(),release_view,self.sha,self.core_manifest)
        def newer(tag):
            return self.release_view(tag if tag else "v999.0.0")
        with self.assertRaisesRegex(ValueError, "latest published stable"):
            gate.prepare(self.setup(),newer,self.sha,self.core_manifest)

if __name__ == "__main__": unittest.main()
