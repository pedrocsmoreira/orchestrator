import unittest
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import next_version as nv


class NextVersionTests(unittest.TestCase):
    def test_first_release_starts_at_initial_version(self):
        commits = [
            nv.Commit("1111111", "feat(app): initial desktop shell"),
            nv.Commit("2222222", "fix(app): enable font-kit"),
        ]
        plan = nv.compute_next_version(None, commits, initial_version="0.1.0")
        self.assertTrue(plan.should_release)
        self.assertEqual(plan.version, "0.1.0")
        self.assertEqual(plan.tag, "v0.1.0")

    def test_multi_commit_pr_with_feat_and_fixes_produces_single_minor_bump(self):
        commits = [
            nv.Commit("aaaaaaa", "fix(app): typo in button"),
            nv.Commit("bbbbbbb", "feat(acp): add model & effort picker"),
            nv.Commit("ccccccc", "fix(host): handle null model"),
            nv.Commit("ddddddd", "docs(plan): update roadmap"),
        ]
        plan = nv.compute_next_version("v0.1.0", commits)
        self.assertTrue(plan.should_release)
        self.assertEqual(plan.bump, "minor")
        self.assertEqual(plan.tag, "v0.2.0")

    def test_fix_only_pr_produces_single_patch_bump(self):
        commits = [
            nv.Commit("1111111", "fix(app): prevent scroll jump"),
            nv.Commit("2222222", "refactor(ui): clean up popover"),
        ]
        plan = nv.compute_next_version("v0.2.0", commits)
        self.assertTrue(plan.should_release)
        self.assertEqual(plan.bump, "patch")
        self.assertEqual(plan.tag, "v0.2.1")

    def test_docs_and_chore_only_pr_skips_release(self):
        commits = [
            nv.Commit("1111111", "docs(plan): add phase 3 notes"),
            nv.Commit("2222222", "chore: update gitignore"),
        ]
        plan = nv.compute_next_version("v0.2.1", commits)
        self.assertFalse(plan.should_release)
        self.assertEqual(plan.bump, "none")

    def test_breaking_change_stays_minor_in_0_x_y_and_major_after_1_0(self):
        commits = [nv.Commit("1111111", "feat(acp)!: change config schema")]

        pre_1 = nv.compute_next_version("v0.3.2", commits)
        self.assertEqual(pre_1.bump, "minor")
        self.assertEqual(pre_1.tag, "v0.4.0")

        post_1 = nv.compute_next_version("v1.3.2", commits)
        self.assertEqual(post_1.bump, "major")
        self.assertEqual(post_1.tag, "v2.0.0")

    def test_pr_labels_override_commits(self):
        feat_commits = [nv.Commit("1111111", "feat(app): huge feature")]

        skip = nv.compute_next_version("v0.4.0", feat_commits, pr_labels=["release:skip"])
        self.assertFalse(skip.should_release)

        major = nv.compute_next_version("v0.4.0", feat_commits, pr_labels=["release:major"])
        self.assertTrue(major.should_release)
        self.assertEqual(major.tag, "v1.0.0")

        docs_only = [nv.Commit("2222222", "docs: minor readme tweak")]
        forced_patch = nv.compute_next_version("v0.4.0", docs_only, pr_labels=["release:patch"])
        self.assertTrue(forced_patch.should_release)
        self.assertEqual(forced_patch.tag, "v0.4.1")

    def test_manual_explicit_version_override(self):
        plan = nv.compute_next_version("v0.9.4", [], manual_override="v1.0.0")
        self.assertTrue(plan.should_release)
        self.assertEqual(plan.version, "1.0.0")
        self.assertEqual(plan.tag, "v1.0.0")

    def test_release_notes_groups_commits_and_includes_compare_link(self):
        commits = [
            nv.Commit("abcdef123456", "feat(acp): model selection"),
            nv.Commit("9876543210ab", "fix(ui): align dropdown"),
            nv.Commit("555555555555", "docs: update architecture"),
        ]
        plan = nv.compute_next_version("v0.1.0", commits)
        notes = nv.render_release_notes(plan, commits, repo_url="https://github.com/acme/orchestrator")
        self.assertIn("### Features", notes)
        self.assertIn("**acp:** model selection (`abcdef1`)", notes)
        self.assertIn("### Fixes & Improvements", notes)
        self.assertIn("**ui:** align dropdown (`9876543`)", notes)
        self.assertIn("https://github.com/acme/orchestrator/compare/v0.1.0...v0.2.0", notes)


if __name__ == "__main__":
    unittest.main()
