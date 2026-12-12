mod settings;
mod shell;
mod theme;
mod ui;

use crate::shell::{OrchestratorShell, Quit, bind_shell_keys};
use crate::ui::bind_text_input_keys;
use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use orchestrator_host::LocalHost;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, PermissionMode, ProjectId, ProjectSummary,
};
use std::path::PathBuf;
use std::sync::Arc;

fn seed_demo_host(host: &LocalHost) -> (Vec<ProjectSummary>, Vec<AgentSessionSummary>) {
    let config = host.config_snapshot();
    let default_harness_name = config
        .default_harness()
        .map(|h| h.name.clone())
        .unwrap_or_else(|| "Antigravity CLI".to_string());
    let default_mode = config.defaults.permission_mode;
    let worktree_base = config.worktrees.base_dir.display().to_string();
    let branch_prefix = config.worktrees.branch_prefix.clone();

    let project_id = ProjectId::new();
    let projects = vec![ProjectSummary {
        id: project_id,
        name: "orchestrator".to_string(),
        root_path: PathBuf::from("~/Documents/GitHub/orchestrator"),
        default_branch: "main".to_string(),
    }];

    let sessions = vec![
        AgentSessionSummary {
            id: AgentSessionId::new(),
            project_id,
            name: "acp-client".to_string(),
            branch: format!("{branch_prefix}acp-client"),
            worktree_path: PathBuf::from(format!("{worktree_base}/orchestrator/acp-client")),
            harness_name: default_harness_name.clone(),
            status: AgentStatus::Idle,
            permission_mode: default_mode,
        },
        AgentSessionSummary {
            id: AgentSessionId::new(),
            project_id,
            name: "diff-review".to_string(),
            branch: format!("{branch_prefix}diff-review"),
            worktree_path: PathBuf::from(format!("{worktree_base}/orchestrator/diff-review")),
            harness_name: default_harness_name,
            status: AgentStatus::AwaitingPermission,
            permission_mode: PermissionMode::Plan,
        },
    ];

    host.seed_state(projects.clone(), sessions.clone());
    (projects, sessions)
}

fn main() {
    application().run(|cx: &mut App| {
        bind_shell_keys(cx);
        bind_text_input_keys(cx);

        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let host = Arc::new(LocalHost::new());
        let (projects, sessions) = seed_demo_host(&host);

        let bounds = Bounds::centered(None, size(px(1360.0), px(840.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Orchestrator".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.0), px(12.0))),
            }),
            ..Default::default()
        };

        let opening = cx.open_window(options, move |_window, cx| {
            cx.new(|cx| OrchestratorShell::new(host, projects, sessions, cx))
        });

        cx.spawn(async move |cx| {
            if let Ok(window) = opening.await {
                let _ = cx.update(|cx| {
                    let _ = window.update(cx, |shell, window, cx| {
                        let composer_focus = shell.composer_focus_handle(cx);
                        window.focus(&composer_focus, cx);
                    });
                    cx.activate(true);
                });
            }
        })
        .detach();
    });
}
