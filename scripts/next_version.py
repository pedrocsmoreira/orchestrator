#!/usr/bin/env python3
"""
Computes the next Semantic Version and categorized release notes for Orchestrator
from Conventional Commits and optional merged PR labels.

Designed for a locked `main` branch where PRs (single- or multi-commit) trigger
releases on merge without pushing version commits back to `main`.
"""

from __future__ import annotations

import argparse
import dataclasses
import pathlib
import re
import subprocess
import sys
from typing import Iterable, Optional

SEMVER_TAG_RE = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)$")
CONVENTIONAL_RE = re.compile(
    r"^(?P<type>[a-zA-Z]+)(?:\((?P<scope>[^)]+)\))?(?P<breaking>!)?:\s*(?P<desc>.+)$"
)
BREAKING_FOOTER_RE = re.compile(r"^BREAKING[ -]CHANGE:\s*", re.MULTILINE)

MINOR_TYPES = {"feat"}
PATCH_TYPES = {"fix", "perf", "refactor", "style"}
SKIP_TYPES = {"docs", "chore", "ci", "test", "build", "revert"}

BUMP_RANK = {"none": 0, "patch": 1, "minor": 2, "major": 3}


@dataclasses.dataclass(frozen=True)
class Commit:
    sha: str
    subject: str
    body: str = ""

    @property
    def short_sha(self) -> str:
        return self.sha[:7]


@dataclasses.dataclass(frozen=True)
class VersionPlan:
    should_release: bool
    version: str
    tag: str
    bump: str
    prev_tag: Optional[str]


def parse_semver(raw: str) -> tuple[int, int, int]:
    match = SEMVER_TAG_RE.match(raw.strip())
    if not match:
        raise ValueError(f"Invalid semantic version: {raw!r}")
    return int(match.group(1)), int(match.group(2)), int(match.group(3))


def classify_commit(commit: Commit) -> tuple[str, Optional[str], str, bool]:
    """
    Returns (commit_type, scope, description, is_breaking).
    Non-conventional commits return ("other", None, subject, is_breaking).
    """
    subject = commit.subject.strip()
    body = commit.body or ""
    has_breaking_footer = bool(BREAKING_FOOTER_RE.search(body))

    match = CONVENTIONAL_RE.match(subject)
    if not match:
        return ("other", None, subject, has_breaking_footer)

    ctype = match.group("type").lower()
    scope = match.group("scope")
    desc = match.group("desc").strip()
    is_breaking = bool(match.group("breaking")) or has_breaking_footer
    return (ctype, scope, desc, is_breaking)


def bump_for_commit(commit: Commit, current_major: int) -> str:
    ctype, _, _, is_breaking = classify_commit(commit)
    if is_breaking:
        # Pre-1.0: stay in 0.x.y until major 1.0.0 is explicitly cut via label/override.
        return "minor" if current_major == 0 else "major"
    if ctype in MINOR_TYPES:
        return "minor"
    if ctype in PATCH_TYPES:
        return "patch"
    return "none"


def label_override(pr_labels: Iterable[str]) -> Optional[str]:
    normalized = {lbl.strip().lower() for lbl in pr_labels if lbl.strip()}
    if "release:skip" in normalized:
        return "none"
    if "release:major" in normalized:
        return "major"
    if "release:minor" in normalized:
        return "minor"
    if "release:patch" in normalized:
        return "patch"
    return None


def compute_next_version(
    latest_tag: Optional[str],
    commits: list[Commit],
    pr_labels: Iterable[str] = (),
    manual_override: str = "auto",
    initial_version: str = "0.1.0",
) -> VersionPlan:
    override = (manual_override or "auto").strip()

    # 1. Explicit version override from workflow_dispatch (e.g. "1.0.0" or "v1.0.0")
    if override not in {"", "auto", "patch", "minor", "major"}:
        maj, min_, pat = parse_semver(override)
        ver = f"{maj}.{min_}.{pat}"
        return VersionPlan(
            should_release=True,
            version=ver,
            tag=f"v{ver}",
            bump="custom",
            prev_tag=latest_tag,
        )

    # 2. First-ever release (no prior v* tag exists)
    if latest_tag is None:
        lbl = label_override(pr_labels)
        if override == "auto" and lbl == "none":
            return VersionPlan(False, "", "", "none", None)

        base_maj, base_min, base_pat = parse_semver(initial_version)
        if override in {"patch", "minor", "major"} or lbl in {"patch", "minor", "major"}:
            eff = override if override != "auto" else lbl
            if eff == "major":
                ver = f"{max(base_maj, 1)}.0.0"
            else:
                ver = f"{base_maj}.{base_min}.{base_pat}"
            return VersionPlan(True, ver, f"v{ver}", eff or "initial", None)

        highest = "none"
        for c in commits:
            b = bump_for_commit(c, base_maj)
            if BUMP_RANK[b] > BUMP_RANK[highest]:
                highest = b
        if highest == "none":
            return VersionPlan(False, "", "", "none", None)

        ver = f"{base_maj}.{base_min}.{base_pat}"
        return VersionPlan(True, ver, f"v{ver}", "initial", None)

    # 3. Subsequent releases (bump from latest_tag)
    cur_maj, cur_min, cur_pat = parse_semver(latest_tag)

    if override in {"patch", "minor", "major"}:
        chosen_bump = override
    else:
        lbl = label_override(pr_labels)
        if lbl is not None:
            chosen_bump = lbl
        else:
            chosen_bump = "none"
            for c in commits:
                b = bump_for_commit(c, cur_maj)
                if BUMP_RANK[b] > BUMP_RANK[chosen_bump]:
                    chosen_bump = b

    if chosen_bump == "none":
        return VersionPlan(False, "", "", "none", latest_tag)

    if chosen_bump == "major":
        next_ver = (cur_maj + 1, 0, 0)
    elif chosen_bump == "minor":
        next_ver = (cur_maj, cur_min + 1, 0)
    else:
        next_ver = (cur_maj, cur_min, cur_pat + 1)

    ver_str = f"{next_ver[0]}.{next_ver[1]}.{next_ver[2]}"
    return VersionPlan(
        should_release=True,
        version=ver_str,
        tag=f"v{ver_str}",
        bump=chosen_bump,
        prev_tag=latest_tag,
    )


def render_release_notes(
    plan: VersionPlan,
    commits: list[Commit],
    repo_url: Optional[str] = None,
) -> str:
    breaking: list[str] = []
    features: list[str] = []
    fixes: list[str] = []
    other: list[str] = []

    for c in commits:
        # Skip noise from GitHub's auto-generated merge commits if other commits exist
        if c.subject.startswith("Merge pull request #") or c.subject.startswith("Merge branch "):
            continue
        ctype, scope, desc, is_breaking = classify_commit(c)
        prefix = f"**{scope}:** " if scope else ""
        line = f"- {prefix}{desc} (`{c.short_sha}`)"
        if is_breaking:
            breaking.append(line)
        elif ctype in MINOR_TYPES:
            features.append(line)
        elif ctype in PATCH_TYPES:
            fixes.append(line)
        else:
            other.append(line)

    sections: list[str] = [f"## Orchestrator {plan.tag}"]
    if breaking:
        sections.append("### Breaking Changes\n" + "\n".join(breaking))
    if features:
        sections.append("### Features\n" + "\n".join(features))
    if fixes:
        sections.append("### Fixes & Improvements\n" + "\n".join(fixes))
    if other:
        sections.append("### Other Changes\n" + "\n".join(other))

    sections.append(
        "### macOS Installation (Apple Silicon)\n"
        f"1. Download **`Orchestrator-{plan.tag}-macos-arm64.dmg`** and drag **Orchestrator.app** to **Applications**.\n"
        "2. Because builds are currently unsigned, run once in Terminal before opening:\n"
        "   ```bash\n"
        "   xattr -cr /Applications/Orchestrator.app\n"
        "   ```"
    )

    if plan.prev_tag and repo_url:
        clean_url = repo_url.rstrip("/")
        sections.append(
            f"**Full Changelog:** {clean_url}/compare/{plan.prev_tag}...{plan.tag}"
        )

    return "\n\n".join(sections) + "\n"


def git_output(args: list[str]) -> str:
    res = subprocess.run(
        ["git", *args],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    return res.stdout


def find_latest_semver_tag() -> Optional[str]:
    out = git_output(["tag", "--list", "v*", "--sort=-v:refname"])
    for line in out.splitlines():
        tag = line.strip()
        if SEMVER_TAG_RE.match(tag):
            return tag
    return None


def read_commits_since(latest_tag: Optional[str]) -> list[Commit]:
    rev_range = f"{latest_tag}..HEAD" if latest_tag else "HEAD"
    sep_field = "\x1f"
    sep_record = "\x1e"
    out = git_output(
        [
            "log",
            rev_range,
            "--no-merges",
            f"--format=%H{sep_field}%s{sep_field}%b{sep_record}",
        ]
    )
    commits: list[Commit] = []
    for raw in out.split(sep_record):
        raw = raw.strip()
        if not raw:
            continue
        parts = raw.split(sep_field)
        sha = parts[0].strip() if len(parts) > 0 else ""
        subject = parts[1].strip() if len(parts) > 1 else ""
        body = parts[2].strip() if len(parts) > 2 else ""
        if sha and subject:
            commits.append(Commit(sha=sha, subject=subject, body=body))
    return commits


def read_cargo_workspace_version(cargo_toml: pathlib.Path) -> str:
    if not cargo_toml.is_file():
        return "0.1.0"
    text = cargo_toml.read_text(encoding="utf-8")
    in_ws_pkg = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_ws_pkg = stripped == "[workspace.package]"
            continue
        if in_ws_pkg and stripped.startswith("version"):
            match = re.search(r'"(\d+\.\d+\.\d+)"', stripped)
            if match:
                return match.group(1)
    return "0.1.0"


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Compute next SemVer release for Orchestrator.")
    parser.add_argument(
        "--labels",
        default="",
        help="Comma-separated PR labels from the merged PR (e.g. 'release:minor,ui').",
    )
    parser.add_argument(
        "--override",
        default="auto",
        help="Manual override: auto, patch, minor, major, or explicit X.Y.Z.",
    )
    parser.add_argument(
        "--repo-url",
        default="",
        help="GitHub repository HTTPS URL for changelog compare link.",
    )
    parser.add_argument(
        "--write-github-output",
        default="",
        help="Optional path to $GITHUB_OUTPUT file.",
    )
    parser.add_argument(
        "--notes-file",
        default="",
        help="Optional path to write Markdown release notes.",
    )
    args = parser.parse_args(argv)

    latest_tag = find_latest_semver_tag()
    commits = read_commits_since(latest_tag)
    labels = [l.strip() for l in args.labels.split(",") if l.strip()]
    initial_version = read_cargo_workspace_version(pathlib.Path("Cargo.toml"))

    plan = compute_next_version(
        latest_tag=latest_tag,
        commits=commits,
        pr_labels=labels,
        manual_override=args.override,
        initial_version=initial_version,
    )

    if args.write_github_output:
        with open(args.write_github_output, "a", encoding="utf-8") as f:
            f.write(f"should_release={'true' if plan.should_release else 'false'}\n")
            f.write(f"version={plan.version}\n")
            f.write(f"tag={plan.tag}\n")
            f.write(f"bump={plan.bump}\n")
            f.write(f"prev_tag={plan.prev_tag or ''}\n")

    if plan.should_release and args.notes_file:
        notes = render_release_notes(plan, commits, repo_url=args.repo_url or None)
        pathlib.Path(args.notes_file).write_text(notes, encoding="utf-8")

    print(
        f"should_release={plan.should_release} prev_tag={plan.prev_tag} "
        f"bump={plan.bump} next_tag={plan.tag} commits={len(commits)}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
