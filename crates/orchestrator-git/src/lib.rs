pub mod diff;

pub use diff::{
    branch_diff, capture_working_tree, cleanup_session_checkpoints, commit_all, diff_trees,
    parse_unified_diff, push_branch, revert_file,
};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitError {
    #[error("path does not exist: {0}")]
    PathNotFound(PathBuf),

    #[error("not a git repository: {0}")]
    NotAGitRepo(PathBuf),

    #[error("repository has no commits yet (create an initial commit before adding worktrees)")]
    NoCommits,

    #[error("invalid worktree name '{0}'")]
    InvalidName(String),

    #[error("branch already exists: {0}")]
    BranchAlreadyExists(String),

    #[error("worktree path already exists: {0}")]
    WorktreePathExists(PathBuf),

    #[error("git command failed (`git {args}`): {stderr}")]
    CommandFailed { args: String, stderr: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub name: String,
    pub root_path: PathBuf,
    pub default_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub slug: String,
    pub branch: String,
    pub worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeStatus {
    pub is_dirty: bool,
    pub changed_files: usize,
}

/// Expands a leading `~` or `~/` to the current user's home directory.
pub fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        return dirs::home_dir().unwrap_or_else(|| path.to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    path.to_path_buf()
}

/// Converts a user-provided task/agent name into a safe Git branch & directory slug.
pub fn sanitize_slug(input: &str) -> Result<String, GitError> {
    let mut slug = String::new();
    let mut prev_dash = false;

    for ch in input.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if matches!(lower, '-' | '_' | ' ' | '/' | '.') {
            if !slug.is_empty() && !prev_dash {
                slug.push('-');
                prev_dash = true;
            }
        }
    }

    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        return Err(GitError::InvalidName(input.to_string()));
    }
    Ok(slug)
}

/// Validates that `path` is inside a Git repository, resolves its canonical root,
/// and detects the repository name and default branch.
pub fn inspect_repo(path: &Path) -> Result<RepoInfo, GitError> {
    let expanded = expand_tilde(path);
    if !expanded.exists() {
        return Err(GitError::PathNotFound(expanded));
    }

    let toplevel = match run_git(&expanded, &["rev-parse", "--show-toplevel"]) {
        Ok(out) => out.trim().to_string(),
        Err(_) => return Err(GitError::NotAGitRepo(expanded)),
    };
    if toplevel.is_empty() {
        return Err(GitError::NotAGitRepo(expanded));
    }

    let root_path = fs::canonicalize(&toplevel).unwrap_or_else(|_| PathBuf::from(&toplevel));
    let name = root_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();

    // Verify the repository has at least one commit so `git worktree add` can succeed.
    if run_git(&root_path, &["rev-parse", "--verify", "HEAD"]).is_err() {
        return Err(GitError::NoCommits);
    }

    let default_branch = detect_default_branch(&root_path);

    Ok(RepoInfo {
        name,
        root_path,
        default_branch,
    })
}

fn detect_default_branch(repo_root: &Path) -> String {
    // 1. Prefer origin/HEAD if configured.
    if let Ok(sym) = run_git(repo_root, &["symbolic-ref", "refs/remotes/origin/HEAD"]) {
        let trimmed = sym.trim();
        if let Some(branch) = trimmed.strip_prefix("refs/remotes/origin/")
            && !branch.is_empty()
        {
            return branch.to_string();
        }
    }

    // 2. Check current checked-out branch if not detached.
    if let Ok(current) = run_git(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        let trimmed = current.trim();
        if !trimmed.is_empty() && trimmed != "HEAD" {
            return trimmed.to_string();
        }
    }

    // 3. Fallback to main / master if present.
    for candidate in ["main", "master"] {
        let ref_name = format!("refs/heads/{candidate}");
        if run_git(repo_root, &["show-ref", "--verify", "--quiet", &ref_name]).is_ok() {
            return candidate.to_string();
        }
    }

    "HEAD".to_string()
}

/// Computes the managed worktree directory path `<base_dir>/<repo_name>/<slug>`.
pub fn compute_worktree_path(base_dir: &Path, repo_name: &str, slug: &str) -> PathBuf {
    expand_tilde(base_dir).join(repo_name).join(slug)
}

/// Provisions a new isolated Git worktree on a newly created branch `<branch_prefix><slug>`
/// branched off `base_branch`.
pub fn create_worktree(
    repo_root: &Path,
    repo_name: &str,
    base_dir: &Path,
    branch_prefix: &str,
    agent_name: &str,
    base_branch: &str,
) -> Result<CreatedWorktree, GitError> {
    let slug = sanitize_slug(agent_name)?;
    let prefix = branch_prefix.trim();
    let branch = if prefix.is_empty() {
        slug.clone()
    } else if prefix.ends_with('/') || prefix.ends_with('-') {
        format!("{prefix}{slug}")
    } else {
        format!("{prefix}/{slug}")
    };

    // Check if branch already exists.
    let ref_name = format!("refs/heads/{branch}");
    if run_git(repo_root, &["show-ref", "--verify", "--quiet", &ref_name]).is_ok() {
        return Err(GitError::BranchAlreadyExists(branch));
    }

    let worktree_path = compute_worktree_path(base_dir, repo_name, &slug);
    if worktree_path.exists() {
        return Err(GitError::WorktreePathExists(worktree_path));
    }

    if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let path_str = worktree_path.to_string_lossy().to_string();
    let start_point = if base_branch.trim().is_empty() {
        "HEAD"
    } else {
        base_branch.trim()
    };

    run_git(
        repo_root,
        &["worktree", "add", "-b", &branch, &path_str, start_point],
    )?;

    let canonical_wt = fs::canonicalize(&worktree_path).unwrap_or(worktree_path);
    Ok(CreatedWorktree {
        slug,
        branch,
        worktree_path: canonical_wt,
    })
}

/// Lists all Git worktrees registered for `repo_root`.
pub fn list_worktrees(repo_root: &Path) -> Result<Vec<WorktreeEntry>, GitError> {
    let out = run_git(repo_root, &["worktree", "list", "--porcelain"])?;
    let mut entries = Vec::new();
    let mut current_path: Option<PathBuf> = None;
    let mut current_head: Option<String> = None;
    let mut current_branch: Option<String> = None;

    for line in out.lines() {
        if line.is_empty() {
            if let Some(path) = current_path.take() {
                entries.push(WorktreeEntry {
                    path,
                    branch: current_branch.take(),
                    head: current_head.take(),
                });
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            if let Some(path) = current_path.take() {
                entries.push(WorktreeEntry {
                    path,
                    branch: current_branch.take(),
                    head: current_head.take(),
                });
            }
            current_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            current_head = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("branch ") {
            let trimmed = rest.trim();
            current_branch = Some(
                trimmed
                    .strip_prefix("refs/heads/")
                    .unwrap_or(trimmed)
                    .to_string(),
            );
        }
    }

    if let Some(path) = current_path.take() {
        entries.push(WorktreeEntry {
            path,
            branch: current_branch.take(),
            head: current_head.take(),
        });
    }

    Ok(entries)
}

/// Checks whether a worktree has uncommitted or untracked changes.
pub fn worktree_status(worktree_path: &Path) -> Result<WorktreeStatus, GitError> {
    if !worktree_path.exists() {
        return Err(GitError::PathNotFound(worktree_path.to_path_buf()));
    }
    let out = run_git(worktree_path, &["status", "--porcelain"])?;
    let changed_files = out.lines().filter(|l| !l.trim().is_empty()).count();
    Ok(WorktreeStatus {
        is_dirty: changed_files > 0,
        changed_files,
    })
}

/// Cleanly removes a worktree directory, prunes stale Git worktree registrations,
/// and optionally deletes its associated local branch.
pub fn remove_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch_to_delete: Option<&str>,
) -> Result<(), GitError> {
    if worktree_path.exists() {
        let path_str = worktree_path.to_string_lossy().to_string();
        if let Err(err) = run_git(repo_root, &["worktree", "remove", "--force", &path_str]) {
            // If Git doesn't recognize it as a registered worktree anymore, clean up directory + prune.
            if worktree_path.exists() {
                let _ = fs::remove_dir_all(worktree_path);
            }
            let _ = run_git(repo_root, &["worktree", "prune"]);
            if worktree_path.exists() {
                return Err(err);
            }
        }
    } else {
        let _ = run_git(repo_root, &["worktree", "prune"]);
    }

    if let Some(branch) = branch_to_delete {
        let branch = branch.trim();
        if !branch.is_empty() {
            let ref_name = format!("refs/heads/{branch}");
            if run_git(repo_root, &["show-ref", "--verify", "--quiet", &ref_name]).is_ok() {
                let _ = run_git(repo_root, &["branch", "-D", branch]);
            }
        }
    }

    Ok(())
}

pub(crate) fn run_git(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(GitError::CommandFailed {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_temp_repo(label: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "orchestrator-git-test-{}-{}",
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
        fs::write(repo.join("README.md"), "# Demo\n").unwrap();
        run_git(&repo, &["add", "."]).unwrap();
        run_git(&repo, &["commit", "-m", "initial commit"]).unwrap();

        (base, worktrees)
    }

    #[test]
    fn sanitize_slug_normalizes_names() {
        assert_eq!(sanitize_slug("Fix Login Bug!").unwrap(), "fix-login-bug");
        assert_eq!(sanitize_slug("  api/v2_auth  ").unwrap(), "api-v2-auth");
        assert!(sanitize_slug("   !!!   ").is_err());
    }

    #[test]
    fn full_worktree_lifecycle_works_on_real_git_repo() {
        let (base, worktrees_base) = init_temp_repo("lifecycle");
        let repo_dir = base.join("demo-repo");

        let info = inspect_repo(&repo_dir).expect("inspect_repo should succeed");
        assert_eq!(info.name, "demo-repo");
        assert_eq!(info.default_branch, "main");

        let wt1 = create_worktree(
            &info.root_path,
            &info.name,
            &worktrees_base,
            "orchestrator/",
            "Agent One",
            &info.default_branch,
        )
        .expect("wt1 should be created");

        let wt2 = create_worktree(
            &info.root_path,
            &info.name,
            &worktrees_base,
            "orchestrator/",
            "Agent Two",
            &info.default_branch,
        )
        .expect("wt2 should be created");

        assert_eq!(wt1.branch, "orchestrator/agent-one");
        assert_eq!(wt2.branch, "orchestrator/agent-two");
        assert!(wt1.worktree_path.exists());
        assert!(wt2.worktree_path.exists());

        // Main checkout + 2 agent worktrees = 3 entries.
        let listed = list_worktrees(&info.root_path).unwrap();
        assert_eq!(listed.len(), 3);

        // Dirty detection in wt1 does not affect wt2.
        assert!(!worktree_status(&wt1.worktree_path).unwrap().is_dirty);
        fs::write(wt1.worktree_path.join("notes.txt"), "hello").unwrap();
        let st1 = worktree_status(&wt1.worktree_path).unwrap();
        assert!(st1.is_dirty);
        assert_eq!(st1.changed_files, 1);
        assert!(!worktree_status(&wt2.worktree_path).unwrap().is_dirty);

        // Duplicate branch name is rejected cleanly.
        let dup = create_worktree(
            &info.root_path,
            &info.name,
            &worktrees_base,
            "orchestrator/",
            "Agent One",
            &info.default_branch,
        );
        assert!(matches!(dup, Err(GitError::BranchAlreadyExists(_))));

        // Clean removal removes worktree dir, Git registration, and branch.
        remove_worktree(&info.root_path, &wt1.worktree_path, Some(&wt1.branch)).unwrap();
        assert!(!wt1.worktree_path.exists());
        assert_eq!(list_worktrees(&info.root_path).unwrap().len(), 2);

        remove_worktree(&info.root_path, &wt2.worktree_path, Some(&wt2.branch)).unwrap();
        assert!(!wt2.worktree_path.exists());
        assert_eq!(list_worktrees(&info.root_path).unwrap().len(), 1);

        let _ = fs::remove_dir_all(&base);
    }
}
