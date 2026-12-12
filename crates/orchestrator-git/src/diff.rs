use crate::{GitError, run_git, worktree_status};
use orchestrator_protocol::{
    DiffBundle, DiffFile, DiffHunk, DiffLine, DiffLineKind, FileChangeStatus,
};
use std::fs;
use std::path::{Component, Path};
use std::process::Command;
use uuid::Uuid;

/// Captures the full working tree (both tracked modifications and untracked
/// non-ignored files) into a Git tree object using a temporary `GIT_INDEX_FILE`,
/// never touching the worktree's real `.git/index`.
///
/// If `pin_ref` is provided (e.g. `refs/orchestrator/checkpoints/<session>/turn-1-pre`),
/// the tree SHA is pinned to that hidden Git ref so `git gc` will not prune it.
pub fn capture_working_tree(
    worktree_path: &Path,
    pin_ref: Option<&str>,
) -> Result<String, GitError> {
    if !worktree_path.exists() {
        return Err(GitError::PathNotFound(worktree_path.to_path_buf()));
    }

    let tmp_index = std::env::temp_dir().join(format!("orchestrator-git-idx-{}", Uuid::new_v4()));
    let run_with_tmp_index = |args: &[&str]| -> Result<String, GitError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(worktree_path)
            .env("GIT_INDEX_FILE", &tmp_index)
            .args(args)
            .output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            Err(GitError::CommandFailed {
                args: args.join(" "),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            })
        }
    };

    let result = (|| {
        run_with_tmp_index(&["read-tree", "HEAD"])?;
        run_with_tmp_index(&["add", "-A"])?;
        let tree_sha = run_with_tmp_index(&["write-tree"])?.trim().to_string();
        if let Some(ref_name) = pin_ref {
            run_git(worktree_path, &["update-ref", ref_name, &tree_sha])?;
        }
        Ok(tree_sha)
    })();

    let _ = fs::remove_file(&tmp_index);
    result
}

/// Removes all hidden checkpoint refs created under
/// `refs/orchestrator/checkpoints/<session_id>/`.
pub fn cleanup_session_checkpoints(repo_root: &Path, session_id: &str) {
    let prefix = format!("refs/orchestrator/checkpoints/{session_id}");
    if let Ok(out) = run_git(
        repo_root,
        &["for-each-ref", "--format=%(refname)", &prefix],
    ) {
        for ref_name in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let _ = run_git(repo_root, &["update-ref", "-d", ref_name]);
        }
    }
}

/// Computes a structured unified diff between any two Git tree/commit refs.
pub fn diff_trees(
    worktree_path: &Path,
    from_ref: &str,
    to_ref: &str,
) -> Result<DiffBundle, GitError> {
    if !worktree_path.exists() {
        return Err(GitError::PathNotFound(worktree_path.to_path_buf()));
    }
    if from_ref == to_ref {
        return Ok(DiffBundle::default());
    }
    let raw = run_git(
        worktree_path,
        &[
            "diff",
            "--unified=3",
            "--no-color",
            "--find-renames",
            from_ref,
            to_ref,
        ],
    )?;
    Ok(parse_unified_diff(&raw))
}

/// Computes the aggregate Branch Diff against `base_branch` (including both
/// commits on the worktree branch and all uncommitted/untracked working tree edits).
pub fn branch_diff(worktree_path: &Path, base_branch: &str) -> Result<DiffBundle, GitError> {
    if !worktree_path.exists() {
        return Err(GitError::PathNotFound(worktree_path.to_path_buf()));
    }

    let current_tree = capture_working_tree(worktree_path, None)?;

    let base_ref = if !base_branch.trim().is_empty() {
        run_git(worktree_path, &["merge-base", base_branch.trim(), "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| base_branch.trim().to_string())
    } else {
        "HEAD".to_string()
    };

    diff_trees(worktree_path, &base_ref, &current_tree)
}

/// Reverts a single file in the worktree back to `HEAD` (or removes it if untracked).
pub fn revert_file(worktree_path: &Path, relative_path: &str) -> Result<(), GitError> {
    if !worktree_path.exists() {
        return Err(GitError::PathNotFound(worktree_path.to_path_buf()));
    }

    let rel = Path::new(relative_path);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir))
    {
        return Err(GitError::InvalidName(relative_path.to_string()));
    }

    let head_spec = format!("HEAD:{relative_path}");
    let tracked_in_head = run_git(worktree_path, &["cat-file", "-e", &head_spec]).is_ok();

    if tracked_in_head {
        let _ = run_git(worktree_path, &["reset", "HEAD", "--", relative_path]);
        run_git(worktree_path, &["checkout", "HEAD", "--", relative_path])?;
    } else {
        let _ = run_git(
            worktree_path,
            &["rm", "-f", "--cached", "--ignore-unmatch", "--", relative_path],
        );
        let full_path = worktree_path.join(rel);
        if full_path.is_dir() {
            fs::remove_dir_all(&full_path)?;
        } else if full_path.exists() {
            fs::remove_file(&full_path)?;
        }
    }

    Ok(())
}

/// Stages all changes in the worktree and commits them with `message`, returning
/// the new short commit SHA.
pub fn commit_all(worktree_path: &Path, message: &str) -> Result<String, GitError> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Err(GitError::InvalidName("commit message cannot be empty".to_string()));
    }

    let status = worktree_status(worktree_path)?;
    if !status.is_dirty {
        return Err(GitError::CommandFailed {
            args: "commit".to_string(),
            stderr: "No uncommitted changes to commit in this worktree.".to_string(),
        });
    }

    run_git(worktree_path, &["add", "-A"])?;
    run_git(worktree_path, &["commit", "-m", trimmed])?;
    let sha = run_git(worktree_path, &["rev-parse", "--short", "HEAD"])?;
    Ok(sha.trim().to_string())
}

/// Pushes the worktree's branch to `origin` with upstream tracking (`-u`).
pub fn push_branch(worktree_path: &Path, branch: &str) -> Result<String, GitError> {
    let trimmed = branch.trim();
    if trimmed.is_empty() {
        return Err(GitError::InvalidName("branch name cannot be empty".to_string()));
    }
    run_git(worktree_path, &["push", "-u", "origin", trimmed])?;
    Ok(format!("Pushed `{trimmed}` to origin."))
}

/// Parses standard `git diff --unified=3` text into a structured `DiffBundle`.
pub fn parse_unified_diff(raw: &str) -> DiffBundle {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current_file: Option<DiffFile> = None;
    let mut current_hunk: Option<DiffHunk> = None;
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;

    let flush_hunk = |file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
        if let (Some(f), Some(h)) = (file.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    };

    let flush_file = |files: &mut Vec<DiffFile>,
                      file: &mut Option<DiffFile>,
                      hunk: &mut Option<DiffHunk>| {
        flush_hunk(file, hunk);
        if let Some(f) = file.take() {
            files.push(f);
        }
    };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_file(&mut files, &mut current_file, &mut current_hunk);
            let (old_p, new_p) = parse_diff_git_paths(rest);
            current_file = Some(DiffFile {
                path: new_p,
                old_path: Some(old_p),
                status: FileChangeStatus::Modified,
                additions: 0,
                deletions: 0,
                is_binary: false,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(file) = current_file.as_mut() else {
            continue;
        };

        if line.starts_with("new file mode") {
            file.status = FileChangeStatus::Added;
            file.old_path = None;
            continue;
        }
        if line.starts_with("deleted file mode") {
            file.status = FileChangeStatus::Deleted;
            continue;
        }
        if let Some(from) = line.strip_prefix("rename from ") {
            file.status = FileChangeStatus::Renamed;
            file.old_path = Some(from.to_string());
            continue;
        }
        if let Some(to) = line.strip_prefix("rename to ") {
            file.status = FileChangeStatus::Renamed;
            file.path = to.to_string();
            continue;
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.is_binary = true;
            continue;
        }
        if line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("old mode")
            || line.starts_with("new mode")
            || line.starts_with("similarity index")
        {
            continue;
        }

        if line.starts_with("@@ ") {
            flush_hunk(&mut current_file, &mut current_hunk);
            let (o, n) = parse_hunk_starts(line);
            old_line = o;
            new_line = n;
            current_hunk = Some(DiffHunk {
                header: line.to_string(),
                lines: Vec::new(),
            });
            continue;
        }

        if let Some(hunk) = current_hunk.as_mut() {
            if let Some(added) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_lineno: None,
                    new_lineno: Some(new_line),
                    content: added.to_string(),
                });
                new_line += 1;
                if let Some(f) = current_file.as_mut() {
                    f.additions += 1;
                }
            } else if let Some(removed) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_lineno: Some(old_line),
                    new_lineno: None,
                    content: removed.to_string(),
                });
                old_line += 1;
                if let Some(f) = current_file.as_mut() {
                    f.deletions += 1;
                }
            } else if let Some(ctx) = line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_lineno: Some(old_line),
                    new_lineno: Some(new_line),
                    content: ctx.to_string(),
                });
                old_line += 1;
                new_line += 1;
            }
        }
    }

    flush_file(&mut files, &mut current_file, &mut current_hunk);

    // Clear redundant `old_path` when it equals `path`.
    for f in &mut files {
        if f.old_path.as_deref() == Some(f.path.as_str()) {
            f.old_path = None;
        }
    }

    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    DiffBundle {
        files,
        total_additions,
        total_deletions,
    }
}

fn parse_diff_git_paths(rest: &str) -> (String, String) {
    // Typical form: `a/path/to/file b/path/to/file`
    if let Some((left, right)) = rest.split_once(" b/") {
        let old = left
            .trim_matches('"')
            .strip_prefix("a/")
            .unwrap_or(left)
            .to_string();
        let new = right.trim_matches('"').to_string();
        return (old, new);
    }
    let cleaned = rest.trim().to_string();
    (cleaned.clone(), cleaned)
}

fn parse_hunk_starts(header: &str) -> (u32, u32) {
    // Format: `@@ -12,7 +14,9 @@ optional context`
    let mut old_start = 1u32;
    let mut new_start = 1u32;

    for token in header.split_whitespace() {
        if let Some(rest) = token.strip_prefix('-') {
            let num = rest.split(',').next().unwrap_or("1");
            if let Ok(v) = num.parse::<u32>() {
                old_start = v;
            }
        } else if let Some(rest) = token.strip_prefix('+') {
            let num = rest.split(',').next().unwrap_or("1");
            if let Ok(v) = num.parse::<u32>() {
                new_start = v;
            }
        }
    }
    (old_start, new_start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{create_worktree, inspect_repo};

    fn setup_worktree(label: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "orchestrator-diff-test-{}-{}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("demo-repo");
        let worktrees = base.join("worktrees");
        fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init", "-b", "main"]).unwrap();
        run_git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        run_git(&repo, &["config", "user.name", "Orchestrator Test"]).unwrap();
        fs::write(repo.join("README.md"), "# Demo\nline two\n").unwrap();
        run_git(&repo, &["add", "."]).unwrap();
        run_git(&repo, &["commit", "-m", "init"]).unwrap();

        let info = inspect_repo(&repo).unwrap();
        let wt = create_worktree(
            &info.root_path,
            &info.name,
            &worktrees,
            "orchestrator/",
            "diff-agent",
            &info.default_branch,
        )
        .unwrap();

        (base, info.root_path, wt.worktree_path)
    }

    #[test]
    fn turn_diffs_and_branch_diff_track_incremental_and_aggregate_changes() {
        let (base, repo_root, wt) = setup_worktree("turns");
        let session_tag = "sess-123";

        // Turn 1: modify README.md and create alpha.txt
        let t1_pre = capture_working_tree(
            &wt,
            Some(&format!("refs/orchestrator/checkpoints/{session_tag}/t1-pre")),
        )
        .unwrap();
        fs::write(wt.join("README.md"), "# Demo Updated\nline two\n").unwrap();
        fs::write(wt.join("alpha.txt"), "hello alpha\n").unwrap();
        let t1_post = capture_working_tree(
            &wt,
            Some(&format!("refs/orchestrator/checkpoints/{session_tag}/t1-post")),
        )
        .unwrap();

        // Turn 2: create beta.txt only
        let t2_pre = capture_working_tree(
            &wt,
            Some(&format!("refs/orchestrator/checkpoints/{session_tag}/t2-pre")),
        )
        .unwrap();
        fs::write(wt.join("beta.txt"), "hello beta\nsecond line\n").unwrap();
        let t2_post = capture_working_tree(
            &wt,
            Some(&format!("refs/orchestrator/checkpoints/{session_tag}/t2-post")),
        )
        .unwrap();

        // Turn 1 diff has README.md + alpha.txt only.
        let turn1 = diff_trees(&wt, &t1_pre, &t1_post).unwrap();
        let t1_paths: Vec<_> = turn1.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(t1_paths, vec!["README.md", "alpha.txt"]);
        assert_eq!(turn1.total_additions, 2);
        assert_eq!(turn1.total_deletions, 1);

        // Turn 2 diff has beta.txt only.
        let turn2 = diff_trees(&wt, &t2_pre, &t2_post).unwrap();
        assert_eq!(turn2.files.len(), 1);
        assert_eq!(turn2.files[0].path, "beta.txt");
        assert_eq!(turn2.files[0].status, FileChangeStatus::Added);
        assert_eq!(turn2.total_additions, 2);

        // Branch diff has all 3 files combined.
        let branch = branch_diff(&wt, "main").unwrap();
        let b_paths: Vec<_> = branch.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(b_paths, vec!["README.md", "alpha.txt", "beta.txt"]);

        // Revert untracked beta.txt and tracked README.md.
        revert_file(&wt, "beta.txt").unwrap();
        revert_file(&wt, "README.md").unwrap();
        let after_revert = branch_diff(&wt, "main").unwrap();
        assert_eq!(after_revert.files.len(), 1);
        assert_eq!(after_revert.files[0].path, "alpha.txt");

        // Commit remaining alpha.txt.
        let sha = commit_all(&wt, "add alpha").unwrap();
        assert!(!sha.is_empty());
        assert!(!worktree_status(&wt).unwrap().is_dirty);

        // Branch diff STILL shows alpha.txt (committed on branch vs main)!
        let branch_after_commit = branch_diff(&wt, "main").unwrap();
        assert_eq!(branch_after_commit.files.len(), 1);
        assert_eq!(branch_after_commit.files[0].path, "alpha.txt");

        cleanup_session_checkpoints(&repo_root, session_tag);
        let _ = fs::remove_dir_all(&base);
    }
}
