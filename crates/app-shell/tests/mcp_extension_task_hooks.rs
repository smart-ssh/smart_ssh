//! Issue #1742: an extension crate can implement the MCP task hooks of
//! `McpExtension` using only `app_shell::mcp_extension` imports.

use app_shell::mcp_extension::{
    DetailedTask, McpCallContext, McpExtension, McpSessionKey, PendingCommand, PendingDecision,
    Task, TaskAnswer, TaskPayload, TaskStatus,
};

struct TaskExtension;

fn task(id: &str) -> Task {
    let mut t = Task::default();
    t.task_id = id.to_string();
    t
}

#[async_trait::async_trait]
impl McpExtension for TaskExtension {
    async fn answer_as_task(
        &self,
        _ctx: McpCallContext,
        pending: PendingCommand,
    ) -> Option<TaskAnswer> {
        // Compile-time use of the decision type in a signature position.
        let _decide = |d: PendingDecision| matches!(d, PendingDecision::Rejected { .. });
        let _ = pending;
        Some(TaskAnswer::new(task("t1")))
    }

    async fn task_status(&self, _ctx: McpCallContext, task_id: &str) -> Option<DetailedTask> {
        Some(DetailedTask::new(task(task_id), TaskPayload::Cancelled))
    }

    async fn cancel_task(&self, _ctx: McpCallContext, task_id: &str) -> bool {
        task_id == "t1"
    }
}

fn ctx() -> McpCallContext {
    McpCallContext::new(McpSessionKey::new(None, Some("test-client")), None)
}

#[tokio::test]
async fn task_hooks_are_implementable_from_the_app_shell_module() {
    let ext = TaskExtension;
    let status = ext.task_status(ctx(), "t1").await.expect("known task");
    assert_eq!(status.status(), TaskStatus::Cancelled);
    assert_eq!(status.task.task_id, "t1");
    assert!(ext.cancel_task(ctx(), "t1").await);
    assert!(!ext.cancel_task(ctx(), "other").await);
}
