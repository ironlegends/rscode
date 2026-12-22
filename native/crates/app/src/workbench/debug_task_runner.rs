//! debugTaskRunner.ts: the tasks around a debug session (`preLaunchTask`, `postDebugTask`), the prompts after a
//! failed task and the notification for a slow one.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use config::workspace::local_folder_key;
use futures::channel::oneshot;
use futures::{FutureExt, future::Fuse, select_biased};
use gpui::{AsyncWindowContext, PromptLevel, WeakEntity};
use serde_json::{Map, Value, json};

use super::Workbench;
use super::debug_service::on_workbench;
use super::problems_view::MARKERS_VIEW_ID;
use super::task_service::{TaskRun, DebugTaskWait, find_task, find_task_in};
use crate::commands::Outcome;
use crate::markers::{ERROR, ReadOptions};
use crate::notifications::{Action, Notification, Progress, Run, Severity};
use crate::tasks::configuration::Task;

const DEBUG_TASK_ERROR_CHOICE_KEY: &str = "debug.taskerrorchoice";
/// `IRunnerTaskSummary`.
#[derive(Debug, PartialEq)]
pub(super) enum TaskSummary {
    Exit(Option<i32>),
    Cancelled,
}

/// Which tasks a start runs before the launch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DebugTasks {
    PreLaunch,
    /// debugService.ts `restartSession`'s `runTasks`.
    Restart,
    /// An automatic restart (`restartData`) runs none.
    None,
}

/// A restart outlives its original adapter, including the delay before a replacement is launched.
type Restart<'a> = Option<(&'a str, &'a TaskRun)>;

/// The tasks of `tasks` from the configuration: whether the session may start.
pub(super) async fn run_debug_tasks(this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, tasks: DebugTasks, config: &Value, folder: Option<&Path>, restart: Restart<'_>) -> Result<bool, String> {
    let allowed = match tasks {
        DebugTasks::None => Ok(true),
        DebugTasks::PreLaunch => run_task_and_check_errors(this, cx, &config["preLaunchTask"], folder, None).await,
        DebugTasks::Restart => {
            for hook in ["preRestartTask", "postDebugTask"] {
                // Upstream does not gate these hooks on errors, but an explicit Stop still ends the restart.
                if run_task(this, cx, &config[hook], folder, restart).await? == Some(TaskSummary::Cancelled) {
                    return Ok(false);
                }
            }
            if !run_task_and_check_errors(this, cx, &config["preLaunchTask"], folder, restart).await? {
                return Ok(false);
            }
            run_task_and_check_errors(this, cx, &config["postRestartTask"], folder, restart).await
        }
    }?;
    Ok(allowed && restart.is_none_or(|(_, guard)| !guard.cancelled.get()))
}

/// `runTaskAndCheckErrors`: whether the session may start (`TaskRunResult.Success`).
pub(super) async fn run_task_and_check_errors(this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, task_id: &Value, folder: Option<&Path>, restart: Restart<'_>) -> Result<bool, String> {
    if no_task(task_id) {
        return Ok(true);
    }
    let exit_code = match run_task(this, cx, task_id, folder, restart).await {
        Ok(None) => None,
        Ok(Some(TaskSummary::Exit(Some(code)))) => Some(code),
        Ok(Some(_)) => return Ok(false),
        Err(message) => return task_error_choice(this, cx, message, task_id, folder).await,
    };
    let (error_count, on_task_errors) = on_workbench(this, cx, |workbench, _, _| {
        let errors = workbench.diagnostics.service.read(ReadOptions { severities: Some(ERROR), take: Some(2), ..Default::default() }).len();
        (errors, workbench.setting("debug.onTaskErrors"))
    })?;
    if exit_code == Some(0) || on_task_errors == "debugAnyway" || (error_count == 0 && exit_code.is_none()) {
        return Ok(true);
    }
    if on_task_errors == "showErrors" {
        on_workbench(this, cx, |workbench, _, cx| workbench.open_panel_view(MARKERS_VIEW_ID, cx))?;
        return Ok(false);
    }
    if on_task_errors == "abort" {
        return Ok(false);
    }
    let label = task_id.as_str().or(task_id["name"].as_str()).unwrap_or_default();
    let message = match (error_count, exit_code) {
        (2.., _) => crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#preLaunchTaskErrors", "Errors exist after running preLaunchTask '{0}'.", &[label]),
        (1, _) => crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#preLaunchTaskError", "Error exists after running preLaunchTask '{0}'.", &[label]),
        (_, Some(code)) => crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#preLaunchTaskExitCode", "The preLaunchTask '{0}' terminated with exit code {1}.", &[label, &code.to_string()]),
        _ => crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#preLaunchTaskTerminated", "The preLaunchTask '{0}' terminated.", &[label]),
    };
    let answer = on_workbench(this, cx, |_, window, cx| {
        crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Warning, &message, None, &[&crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#debugAnyway"), "&&Debug Anyway"), &crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#showErrors"), "&&Show Errors"), &crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#abort"), "Abort")], Some(&crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#remember"), "Remember my choice in user settings")), cx)
    })?;
    let (choice, remember) = answer.await.unwrap_or((2, false));
    on_workbench(this, cx, |workbench, _, cx| {
        if remember {
            let value = ["debugAnyway", "showErrors", "abort"][choice];
            workbench.update_setting("debug.onTaskErrors", json!(value));
        }
        if choice == 1 {
            workbench.open_panel_view(MARKERS_VIEW_ID, cx);
        }
    })?;
    Ok(choice == 0)
}

/// The `catch` of `runTaskAndCheckErrors`: the choice remembered for this message, else Debug Anyway, Configure Task
/// or Cancel.
async fn task_error_choice(this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, message: String, task_id: &Value, folder: Option<&Path>) -> Result<bool, String> {
    let key = task_error_choice_key(&message, task_id, folder);
    let mut choices: Map<String, Value> = on_workbench(this, cx, |workbench, _, _| {
        workbench.workspace_storage.lock().unwrap().get(DEBUG_TASK_ERROR_CHOICE_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
    })?;
    let choice = match choices.get(&key).and_then(Value::as_u64) {
        Some(choice) => choice as usize,
        None => {
            let answer = on_workbench(this, cx, |_, window, cx| {
                crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &message, None, &[&crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#debugAnyway"), "&&Debug Anyway"), &crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#configureTask"), "Configure Task"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], Some(&crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#rememberTask"), "Remember my choice for this task")), cx)
            })?;
            let (choice, remember) = answer.await.unwrap_or((2, false));
            if remember {
                choices.insert(key, json!(choice));
                let stored = Value::Object(choices).to_string();
                on_workbench(this, cx, |workbench, _, _| workbench.workspace_storage.lock().unwrap().set(DEBUG_TASK_ERROR_CHOICE_KEY, stored))?;
            }
            choice
        }
    };
    if choice == 1 {
        on_workbench(this, cx, |workbench, window, cx| workbench.run_configure_tasks(window, cx))?;
    }
    Ok(choice == 0)
}

/// Resolve and trust the prerequisite before starting any terminal.
async fn prepare_task(this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, task_id: &Value, folder: Option<&Path>) -> Result<Option<Task>, String> {
    let fetched = on_workbench(this, cx, |workbench, _, cx| workbench.fetch_tasks(None, cx))?;
    let tasks = fetched.await.unwrap_or_default();
    let Some(task) = find_debug_task(&tasks, task_id, folder) else {
        return Err(match task_id.as_str() {
            Some(name) => crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#DebugTaskNotFoundWithTaskId", "Could not find the task '{0}'.", &[name]),
            None => crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#DebugTaskNotFound"), "Could not find the specified task.").into_owned(),
        });
    };
    // `ITaskService.run` asks for workspace trust first and, refused, resolves with no summary.
    let trust = on_workbench(this, cx, |workbench, window, cx| workbench.request_task_trust(window, cx))?;
    let trusted = match trust {
        Outcome::Ready(answer) => answer == Ok(json!(true)),
        Outcome::Pending(answer) => answer.await == Ok(Ok(json!(true))),
    };
    Ok(trusted.then_some(task))
}

/// `runTask`: the summary of the task's run, `None` with no task or when it did not need to run; an error for a
/// task that cannot be found or a background task that never reports its start.
pub(super) async fn run_task(this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, task_id: &Value, folder: Option<&Path>, restart: Restart<'_>) -> Result<Option<TaskSummary>, String> {
    if restart.is_some_and(|(_, guard)| guard.cancelled.get()) { return Ok(Some(TaskSummary::Cancelled)); }
    if no_task(task_id) {
        return Ok(None);
    }
    let (run, cancelled) = on_workbench(this, cx, |workbench, _, _| workbench.track_debug_task(restart.map(|(id, _)| id)))?;
    let mut cancelled = cancelled.fuse();
    let task = {
        let preparation = prepare_task(this, cx, task_id, folder).fuse();
        futures::pin_mut!(preparation);
        select_biased! {
            _ = cancelled => return Ok(Some(TaskSummary::Cancelled)),
            task = preparation => task?,
        }
    };
    let Some(task) = task else { return Ok(None) };
    let wait = on_workbench(this, cx, |workbench, window, cx| workbench.run_task_for_debug(task.clone(), run.clone(), window, cx))?;
    let mut done = async move {
        match wait {
            DebugTaskWait::Idle => None,
            DebugTaskWait::Exit(ended) => Some(TaskSummary::Exit(ended.await.ok().flatten())),
            DebugTaskWait::Inactive(inactive) => match inactive.await {
                Ok(false) => None,
                Ok(true) => Some(TaskSummary::Exit(None)),
                // A background task that ended with an exit code and never went inactive: upstream waits on.
                Err(_) => std::future::pending().await,
            },
        }
    }
    .boxed_local()
    .fuse();
    let timer = |cx: &AsyncWindowContext, seconds| cx.background_executor().timer(Duration::from_secs(seconds)).fuse();
    // The timers start once the task has its input (`AcquiredInput`): until it launched they start again.
    let wait_time = if task.is_background { 5 } else { 10 };
    let mut not_tracked = timer(cx, wait_time);
    let mut slow = timer(cx, 10);
    let mut slow_choice: Fuse<oneshot::Receiver<Result<Value, Value>>> = Fuse::terminated();
    let mut slow_notification = None;
    let terminate = |this: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, configure: bool| {
        on_workbench(this, cx, |workbench, window, cx| {
            workbench.stop_debug_task(&run, window, cx);
            if configure {
                workbench.open_task_entry(&task, window, cx);
            }
        })
    };
    let result = loop {
        select_biased! {
            _ = cancelled => {
                terminate(this, cx, false)?;
                break Ok(Some(TaskSummary::Cancelled));
            }
            summary = done => break Ok(summary),
            _ = not_tracked => match run.started() {
                Some(true) => {}
                Some(false) => break Err(crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#taskNotTracked", "The task '{0}' has not exited and doesn't have a 'problemMatcher' defined. Make sure to define a problem matcher for watch tasks.", &[&task_label(task_id)])),
                None => not_tracked = timer(cx, wait_time),
            },
            _ = slow => {
                let launched = run.started().is_some();
                let hide = on_workbench(this, cx, |workbench, _, _| workbench.setting("debug.hideSlowPreLaunchWarning") == true)?;
                if !launched {
                    slow = timer(cx, 10);
                } else if !hide {
                    let can_configure = !super::task_configure::is_contributed(&task);
                    let (key, choice) = on_workbench(this, cx, |workbench, _, cx| workbench.show_slow_task_notification(&task.name, can_configure, cx))?;
                    slow_notification = key;
                    slow_choice = choice.fuse();
                }
            }
            choice = slow_choice => match choice.ok().and_then(Result::ok).and_then(|choice| choice.as_u64()) {
                Some(0) => break Ok(Some(TaskSummary::Exit(Some(0)))),
                Some(choice) => {
                    let can_configure = !super::task_configure::is_contributed(&task);
                    terminate(this, cx, can_configure && choice == 1)?;
                    break Ok(Some(TaskSummary::Cancelled));
                }
                None => {}
            },
        }
    };
    if let Some(key) = slow_notification {
        on_workbench(this, cx, |workbench, window, cx| {
            workbench.notifications.replies.remove(&key);
            workbench.close_notification(key, window, cx);
        })?;
    }
    result
}

/// Match the launch folder before the shared workspace-file or user tasks, never a sibling folder.
fn find_debug_task(tasks: &[Task], reference: &Value, folder: Option<&Path>) -> Option<Task> {
    let Some(folder) = folder else { return find_task(tasks, reference) };
    let folder = local_folder_key(folder);
    let in_folder = |path: &Path| local_folder_key(path) == folder;
    let local = tasks.iter().filter(|task| !task.from_workspace_file && match &task.source["scope"] {
        scope @ Value::Object(_) => crate::debug::configuration_folder(scope).as_deref().is_some_and(in_folder),
        // TaskScope.Global has no folder. Older DTOs can carry a scope without the folder URI.
        scope => scope.as_u64() != Some(1) && task.workspace_folder.as_deref().is_some_and(in_folder) && !task.is_user(),
    });
    if let Some(task) = find_task_in(local, reference) { return Some(task); }
    for user in [false, true] {
        let mut shared = tasks.iter().filter(|task| if user { task.is_user() } else { task.from_workspace_file });
        let preferred = shared.clone().filter(|task| task.provider.as_ref().is_some_and(|(path, _)| in_folder(path)));
        if let Some(task) = find_task_in(preferred, reference).or_else(|| find_task_in(shared.clone().filter(|task| task.provider.is_none()), reference)) {
            return Some(task);
        }
        // A shared alias can explicitly name a bound task ID, but its label cannot choose a sibling by inference.
        if let Some(task) = shared.find(|task| reference.as_str() == Some(task.id.as_str())) {
            return Some(task.clone());
        }
    }
    // A qualified global label or ID already addresses a folderless contribution, not a sibling.
    let name = reference.as_str()?;
    let mut globals = tasks.iter().filter(|task| task.source["scope"] == 1 && (task.id == name || (task.label == name && task.label != task.name)));
    let task = globals.next()?;
    globals.next().is_none().then(|| task.clone())
}

/// `!taskId`.
fn no_task(task_id: &Value) -> bool {
    task_id.is_null() || task_id == ""
}

/// Never reuse a remembered missing-task decision across launch folders.
fn task_error_choice_key(message: &str, task_id: &Value, folder: Option<&Path>) -> String {
    folder.map_or_else(|| message.to_owned(), |folder| json!([local_folder_key(folder), task_id, message]).to_string())
}

/// The task's name as the messages show it: the label, or the identifier as JSON.
fn task_label(task_id: &Value) -> String {
    match task_id.as_str() {
        Some(label) => label.to_owned(),
        None => task_id.to_string(),
    }
}

impl Workbench {
    pub(super) fn track_debug_task(&mut self, restart: Option<&str>) -> (Rc<TaskRun>, oneshot::Receiver<()>) {
        let run = Rc::new(TaskRun::default());
        let (cancel, cancelled) = oneshot::channel();
        self.debug.task_cancels.retain(|(_, _, cancel)| !cancel.is_canceled());
        self.debug.task_cancels.push((run.clone(), restart.map(str::to_owned), cancel));
        (run, cancelled)
    }

    /// Stop one restart or all pending debug work.
    pub(super) fn cancel_debug_tasks(&mut self, restart: Option<&str>) {
        for (run, _, cancel) in self.debug.task_cancels.extract_if(.., |(_, owner, _)| restart.is_none() || owner.as_deref() == restart) {
            run.cancelled.set(true);
            let _ = cancel.send(());
        }
    }

    /// "Waiting for preLaunchTask '{0}'...": a notification with progress and Debug Anyway, Configure Task (for a
    /// tasks.json task) and Abort; it answers the pressed button's index.
    fn show_slow_task_notification(&mut self, name: &str, can_configure: bool, cx: &mut gpui::Context<Self>) -> (Option<u64>, oneshot::Receiver<Result<Value, Value>>) {
        let mut buttons = vec![crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#debugAnywayNoMemo"), "Debug Anyway"), crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#abort"), "Abort")];
        if can_configure {
            buttons.insert(1, crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugTaskRunner#configureTask"), "Configure Task"));
        }
        let mut notification = Notification::new(Severity::Info, crate::nls::localize_args("vs/workbench/contrib/debug/browser/debugTaskRunner#runningTask", "Waiting for preLaunchTask '{0}'...", &[name]));
        notification.primary = buttons.into_iter().enumerate().map(|(index, label)| Action { id: format!("workbench.notification.choice.{index}"), label: label.into_owned(), run: Run::Reply(index as u64) }).collect();
        notification.progress = Some(Progress { infinite: true, ..Progress::default() });
        let (sender, receiver) = oneshot::channel();
        let key = self.notify(notification);
        if let Some(key) = key {
            self.notifications.replies.insert(key, sender);
        }
        cx.notify();
        (key, receiver)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::Receiver;

    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::host_sync::HostMessage;

    /// The error a start reaches past the tasks, in debugService.ts `showError`'s dialog: no adapter is registered for
    /// `mock`.
    const PAST_THE_TASKS: &str = "Configured debug type 'mock' is not supported.";

    fn start_with_pre_launch_task(cx: &mut TestAppContext, before_reply: impl FnOnce(&Entity<Workbench>, &mut VisualTestContext, &mut oneshot::Receiver<Result<Value, Value>>)) -> (Entity<Workbench>, &mut VisualTestContext, Receiver<HostMessage>) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        // A writable User folder: `debug.onTaskErrors` must reach the settings, or the start prompts.
        let user = std::env::temp_dir().join(format!("rscode-{}-{}/User", crate::test_name(), std::process::id()));
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user, None)));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));
        let mut result = workbench.update_in(cx, |workbench, window, cx| {
            // The test observes the workbench dialog queue, which native message boxes bypass.
            workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
            workbench.tasks.matchers = crate::tasks::problem_matcher::Registry::new(&[]);
            workbench.tasks.providers.push((1, "gulp".into()));
            let config = json!({ "type": "mock", "request": "launch", "name": "Mock", "preLaunchTask": "gulp: build" });
            workbench.start_debugging(None, config, json!({}), DebugTasks::PreLaunch, window, cx)
        });
        let provider = (0..4).find_map(|_| {
            cx.run_until_parked();
            receiver.try_iter().find(|message| message.method == "$provideTasks")?.reply
        }).expect("debug waits for provider");
        before_reply(&workbench, cx, &mut result);
        let dto = json!({ "_id": "gulp-build", "name": "build", "definition": { "type": "gulp", "task": "build" }, "source": { "label": "gulp" }, "execution": { "customExecution": "customExecution" }, "problemMatchers": [] });
        let _ = provider.send(Ok(json!({ "tasks": [dto] })));
        cx.run_until_parked();
        (workbench, cx, receiver)
    }

    fn dialogs(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
        workbench.read_with(cx, |workbench, _| workbench.dialogs.iter().map(|shown| shown.dialog.message.clone()).collect())
    }

    fn end_task(workbench: &Entity<Workbench>, cx: &mut VisualTestContext, code: i32) {
        workbench.update_in(cx, |workbench, window, cx| {
            let task = workbench.running_tasks().pop().expect("the preLaunchTask runs");
            let terminal = workbench.task_terminal(&task).unwrap();
            workbench.task_process_exited(terminal, Some(code), window, cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn debug_tasks_prefer_the_launch_folder_for_a_shared_label() {
        let task = |folder: &str| Task {
            id: folder.into(),
            label: "build".into(),
            name: "build".into(),
            workspace_folder: Some(Path::new(folder).to_path_buf()),
            source: json!({ "label": "Workspace", "extensionId": "$core", "scope": { "scheme": "file", "path": folder } }),
            ..Default::default()
        };
        let tasks = [task("alpha"), task("bravo")];
        let user = Task { id: "user".into(), source: json!({ "label": "User" }), ..task("alpha") };
        let global = Task { id: "global".into(), source: json!({ "extensionId": "$core", "scope": 1 }), ..task("bravo") };
        let shared = Task { id: "shared".into(), from_workspace_file: true, ..task("alpha") };
        let elsewhere = [task("alpha"), global, user, shared];
        let reference = json!("build");
        let scoped = |tasks: &[Task]| find_debug_task(tasks, &reference, Some(Path::new("bravo"))).map(|task| task.id);
        assert_eq!((scoped(&tasks), scoped(&elsewhere[..2]), scoped(&elsewhere[..3]), scoped(&elsewhere)), (Some("bravo".into()), None, Some("user".into()), Some("shared".into())));
        assert_eq!(find_debug_task(&tasks, &reference, Some(Path::new("BRAVO"))).is_some(), !cfg!(target_os = "linux"));
        assert_eq!(find_debug_task(&tasks, &reference, None).unwrap().id, "alpha");
        let global = Task { label: "fixture: build".into(), ..elsewhere[1].clone() };
        let global_lookup = |tasks: &[Task], name: &str| find_debug_task(tasks, &json!(name), Some(Path::new("bravo"))).map(|task| task.id);
        assert_eq!(global_lookup(&[elsewhere[0].clone(), global.clone()], "fixture: build").as_deref(), Some("global"));
        let other_global = Task { id: "other-global".into(), ..global.clone() };
        assert_eq!(global_lookup(&[global, other_global], "fixture: build"), None, "an ambiguous provider label is not a fallback");

        let dto = json!({
            "name": "build", "definition": { "type": "fixture" },
            "source": { "extensionId": "fixture.tasks", "scope": { "scheme": "file", "path": "bravo" } },
            "execution": { "commandLine": "echo fixture" }
        });
        let provided = Task::from_dto(&dto, None, Some(Path::new("alpha"))).unwrap();
        let configure = |folder| Task { configures: true, definition: provided.definition.clone(), ..task(folder) };
        let merged = super::super::task_service::merge_tasks(vec![configure("alpha"), configure("bravo")], vec![provided.clone()]);
        assert_eq!(scoped(&merged).as_deref(), Some("bravo"));
        assert_eq!(merged[0].workspace_folder.as_deref(), Some(Path::new("alpha")), "choosing Bravo does not change the default execution folder");
        let mut global = dto.clone();
        global["source"]["scope"] = json!(1);
        global["execution"]["commandLine"] = json!("echo global");
        let global = Task::from_dto(&global, None, Some(Path::new("alpha"))).unwrap();
        for providers in [vec![global.clone()], vec![global.clone(), provided.clone()], vec![provided.clone(), global.clone()]] {
            let scoped_bravo = providers.len() == 2;
            let aliases = super::super::task_service::merge_tasks(vec![configure("alpha"), configure("bravo"), configure("bravo")], providers);
            assert_eq!(aliases.len(), 2, "one entry per authored ID");
            for (folder, expected) in [("alpha", &global), ("bravo", if scoped_bravo { &provided } else { &global })] {
                let selected = find_debug_task(&aliases, &reference, Some(Path::new(folder))).unwrap();
                assert_eq!(selected.id, folder);
                assert_eq!(selected.execution, expected.execution);
            }
        }
        let mut alpha_dto = dto.clone();
        alpha_dto["source"]["scope"]["path"] = json!("alpha");
        let alpha = Task::from_dto(&alpha_dto, None, Some(Path::new("alpha"))).unwrap();
        let bravo = Task::from_dto(&dto, None, Some(Path::new("alpha"))).unwrap();
        let mut shared = Task { from_workspace_file: true, ..configure("alpha") };
        for user in [false, true] {
            if user {
                shared.from_workspace_file = false;
                shared.source = json!({ "label": "User" });
            }
            let local = Task { name: "local".into(), label: "local".into(), ..configure("bravo") };
            for providers in [[global.clone(), bravo.clone()], [bravo.clone(), global.clone()]] {
                let aliases = super::super::task_service::merge_tasks(vec![local.clone(), shared.clone()], providers.into());
                assert_eq!(find_debug_task(&aliases, &reference, Some(Path::new("bravo"))).unwrap().provider, bravo.provider);
            }
            let both = super::super::task_service::merge_tasks(vec![shared.clone()], vec![alpha.clone(), bravo.clone()]);
            assert_eq!(scoped(&both), Some(both[1].id.clone()));
            assert_eq!(scoped(&both[..1]), None, "a shared label does not explicitly bind the sibling provider");
            assert_eq!(find_debug_task(&both[..1], &json!(both[0].id), Some(Path::new("bravo"))).unwrap().id, both[0].id, "an exact shared alias ID can address its bound provider");
            assert!(find_debug_task(&both, &reference, Some(Path::new("charlie"))).is_none(), "never guess between multiple remote providers");
        }
        let decision = |folder| task_error_choice_key("Missing build", &reference, Some(Path::new(folder)));
        assert_ne!(decision("alpha"), decision("bravo"));
        assert_ne!(decision("bravo"), task_error_choice_key("Missing build", &reference, None));
    }

    #[gpui::test]
    fn prerequisites_with_unresolved_inputs_cannot_start_debugging(cx: &mut TestAppContext) {
        let (dir, workbench, cx) = crate::workbench::editor_groups::tests::workbench_with("debug-foreground-input", &[], cx);
        let (alpha, bravo) = (dir.join("alpha"), dir.join("bravo"));
        let workspace_file = dir.join("both.code-workspace");
        std::fs::write(&workspace_file, r#"{ "folders": [{ "path": "alpha" }, { "path": "bravo" }] }"#).unwrap();
        let workspace = config::workspace::Workspace::from_file(workspace_file);
        for (folder, task) in [
            (&alpha, json!({ "label": "compile", "dependsOn": [] })),
            (&bravo, json!({ "label": "compile", "type": "shell", "command": "${input:missing}" })),
        ] {
            std::fs::create_dir_all(folder.join(".vscode")).unwrap();
            std::fs::write(folder.join(".vscode/tasks.json"), json!({ "version": "2.0.0", "tasks": [task, { "label": "broken watch", "type": "shell", "command": "${input:missing}", "isBackground": true }] }).to_string()).unwrap();
        }
        let (reply, mut result) = oneshot::channel();
        workbench.update_in(cx, |workbench, window, cx| {
            *workbench.settings.lock().unwrap() = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()));
            workbench.folder = Some(crate::explorer::FileTree::new(workspace, workbench.settings.clone()));
            workbench.update_setting("debug.onTaskErrors", json!("abort"));
            cx.spawn_in(window, async move |workbench, cx| {
                let wrong = run_task_and_check_errors(&workbench, cx, &json!("compile"), Some(&bravo), None).await;
                let control = run_task_and_check_errors(&workbench, cx, &json!("compile"), Some(&alpha), None).await;
                let background = run_task_and_check_errors(&workbench, cx, &json!("broken watch"), Some(&bravo), None).await;
                let _ = reply.send((wrong, control, background));
            }).detach();
        });
        cx.run_until_parked();
        assert_eq!(result.try_recv(), Ok(Some((Ok(false), Ok(true), Ok(false)))), "Bravo's failed foreground and background inputs refuse debugging");
        assert!(workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().any(|item| {
            let text = item.message.text();
            text.contains("missing") && text.contains("inputs")
        })));
        assert!(workbench.read_with(cx, |workbench, _| workbench.running_tasks().is_empty()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn stopping_a_pending_pre_restart_task_prevents_its_terminal(cx: &mut TestAppContext) {
        let (dir, workbench, cx) = crate::workbench::editor_groups::tests::workbench_with("debug-stop-input", &[], cx);
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(dir.join(".vscode/tasks.json"), json!({
            "version": "2.0.0",
            "tasks": [{"label": "compile", "type": "shell", "command": "echo ${input:word} ${command:fixture.gate} ${command:fixture.next}"}],
            "inputs": [{"id": "word", "type": "promptString", "description": "Build word", "default": "fixture"}]
        }).to_string()).unwrap();
        let workspace = config::workspace::Workspace::folder(dir.clone());
        let (release, pending) = oneshot::channel();
        let pending = Rc::new(std::cell::RefCell::new(Some(pending)));
        let (sender, host) = std::sync::mpsc::channel();
        workbench.update(cx, |workbench, _| {
            workbench.host = crate::host_sync::HostSync::new(sender);
            *workbench.settings.lock().unwrap() = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()));
            workbench.folder = Some(crate::explorer::FileTree::new(workspace, workbench.settings.clone()));
            let pending = pending.clone();
            workbench.commands.register("fixture.gate", move |_, _, _, _| Outcome::Pending(pending.take().unwrap()));
            workbench.commands.register("fixture.next", |_, _, _, _| panic!("Stop admitted another input command"));
        });
        let before = workbench.read_with(cx, |workbench, _| workbench.terminal_view.instances.len());
        let drain_host = || {
            for m in host.try_iter() {
                assert!(m.method != "$startDASession" && !(m.method == "$sendDAMessage" && m.args[1]["command"] == "restart"));
                if m.proxy == "ExtHostExtensionService" && m.method == "$activateByEvent" {
                    m.reply.unwrap().send(Ok(Value::Null)).unwrap();
                }
            }
        };
        let mut release = Some(release);
        for (round, (native_restart, stop)) in [(false, "delay"), (false, "active"), (false, "all"), (false, "child"), (true, "parent"), (true, "active"), (true, "other")].into_iter().enumerate() {
            let mut result = workbench.update_in(cx, |workbench, window, cx| {
                workbench.debug.sessions.clear();
                let config = json!({"type": "mock", "preRestartTask": "compile"});
                for (id, handle) in [("active", 10), ("other", 11), ("child", 12)] {
                    let options = json!({"suppressSaveBeforeStart": true, "lifecycleManagedByParent": id == "child", "parentSessionID": (id == "child").then_some("active")});
                    let mut session = crate::debug::session::Session::new(id.into(), handle + 3 * round as u32, config.clone(), config.clone(), None, options);
                    session.capabilities = json!({"supportsRestartRequest": native_restart});
                    workbench.debug.sessions.push(session);
                }
                workbench.restart_session(if stop == "parent" { "child" } else { "active" }.into(), None, window, cx)
            });
            cx.run_until_parked();
            if !native_restart {
                workbench.update_in(cx, |workbench, window, cx| workbench.session_ended("active", window, cx));
                cx.run_until_parked();
                if stop == "delay" {
                    workbench.update_in(cx, |workbench, window, cx| drop(workbench.stop_session(Some("active".into()), false, false, window, cx)));
                }
                cx.executor().advance_clock(Duration::from_millis(300));
                cx.run_until_parked();
            }
            if stop != "delay" {
                drain_host();
                cx.run_until_parked();
                workbench.update_in(cx, |workbench, window, cx| {
                    let input = workbench.quick_inputs.current().unwrap_or_else(|| panic!("no task input: native={native_restart}, stop={stop}"));
                    let id = input.id;
                    assert_eq!(input.prompt.as_deref(), Some("Build word"));
                    let target = match stop { "all" => None, "parent" => Some("active"), id => Some(id) };
                    drop(workbench.stop_session(target.map(str::to_owned), false, false, window, cx));
                    workbench.quick_inputs.get_mut(id).unwrap().accept_from_ui();
                    workbench.flush_quick_input_events(window, cx);
                });
                cx.run_until_parked();
            }
            assert_eq!(pending.borrow().is_some(), stop != "other");
            if stop == "other" {
                workbench.update_in(cx, |workbench, window, cx| drop(workbench.stop_session(Some("active".into()), false, false, window, cx)));
                release.take().unwrap().send(Ok(json!("completed normally"))).unwrap();
                cx.run_until_parked();
            }
            assert_eq!(result.try_recv(), Ok(Some(Ok(Value::Null))));
            drain_host();
            assert_eq!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.instances.len()), before);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn stopping_during_task_provider_lookup_discards_the_late_task(cx: &mut TestAppContext) {
        let (workbench, cx, host) = start_with_pre_launch_task(cx, |workbench, cx, result| {
            assert_eq!(result.try_recv(), Ok(None));
            workbench.update(cx, |workbench, _| workbench.cancel_debug_tasks(None));
            cx.run_until_parked();
            assert_eq!(result.try_recv(), Ok(Some(Ok(json!(false)))), "Stop settles before provider reply");
        });
        assert!(!host.try_iter().any(|message| message.method == "$onDidStartTask"));
        assert!(workbench.read_with(cx, |workbench, _| workbench.running_tasks().is_empty()));
    }

    #[gpui::test]
    fn the_session_starts_after_its_pre_launch_task_ends(cx: &mut TestAppContext) {
        let (workbench, cx, _host) = start_with_pre_launch_task(cx, |_, _, _| {});
        assert!(!dialogs(&workbench, cx).contains(&PAST_THE_TASKS.to_owned()), "the start waits for the task");
        end_task(&workbench, cx, 0);
        assert!(dialogs(&workbench, cx).contains(&PAST_THE_TASKS.to_owned()));
    }

    #[gpui::test]
    fn a_failed_pre_launch_task_aborts_the_start_with_on_task_errors_abort(cx: &mut TestAppContext) {
        let (workbench, cx, _host) = start_with_pre_launch_task(cx, |_, _, _| {});
        workbench.update(cx, |workbench, _| workbench.update_setting("debug.onTaskErrors", json!("abort")));
        end_task(&workbench, cx, 3);
        assert!(!dialogs(&workbench, cx).contains(&PAST_THE_TASKS.to_owned()));
        assert!(!workbench.read_with(cx, |workbench, _| workbench.debug.initializing));
    }

    #[gpui::test]
    fn a_platform_specific_pre_launch_task_in_code_workspace_launch_json_runs(cx: &mut TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-{}-{}", crate::test_name(), std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("project");
        std::fs::create_dir_all(folder.join(".vscode")).unwrap();
        let platform = crate::debug::configuration::current_platform_key();
        let mut launch_config = json!({ "type": "mock", "request": "launch", "name": "Launch" });
        launch_config[platform] = json!({ "preLaunchTask": "gulp: build" });
        std::fs::write(
            folder.join(".vscode/launch.json"),
            json!({ "version": "0.2.0", "configurations": [launch_config] }).to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join(".vscode/tasks.json"),
            json!({
                "version": "2.0.0",
                "tasks": [{ "label": "marker-task", "type": "shell", "command": "echo TASK_RAN" }]
            })
            .to_string(),
        )
        .unwrap();
        let workspace_file = dir.join("project.code-workspace");
        std::fs::write(&workspace_file, r#"{ "folders": [{ "path": "project" }] }"#).unwrap();
        let workspace = config::workspace::Workspace::from_file(workspace_file);
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (sender, receiver) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));
        workbench.update_in(cx, |workbench, window, cx| {
            let configured = workbench.configured_tasks();
            assert!(find_task(&configured, &json!("marker-task")).is_some(), "folder tasks.json is found in a .code-workspace");
            // The test observes the workbench dialog queue, which native message boxes bypass.
            workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
            workbench.tasks.matchers = crate::tasks::problem_matcher::Registry::new(&[]);
            workbench.tasks.providers.push((1, "gulp".into()));
            drop(workbench.start_debugging(Some(folder.clone()), json!("Launch"), json!({ "startedByUser": true }), DebugTasks::PreLaunch, window, cx));
        });
        let dto = json!({ "_id": "gulp-build", "name": "build", "definition": { "type": "gulp", "task": "build" }, "source": { "label": "gulp" }, "execution": { "customExecution": "customExecution" }, "problemMatchers": [] });
        for _ in 0..4 {
            cx.run_until_parked();
            for message in receiver.try_iter().filter(|message| message.method == "$provideTasks") {
                let _ = message.reply.unwrap().send(Ok(json!({ "tasks": [dto.clone()] })));
            }
        }
        cx.run_until_parked();
        assert!(!dialogs(&workbench, cx).contains(&PAST_THE_TASKS.to_owned()), "the start waits for the platform preLaunchTask");
        end_task(&workbench, cx, 0);
        assert!(dialogs(&workbench, cx).contains(&PAST_THE_TASKS.to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
