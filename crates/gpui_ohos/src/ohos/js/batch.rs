//! 批处理：一组不取返回值的调用合成一次 JS 线程任务。

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use crate::ohos::js::thread::EnvHandle;

type Task = Box<dyn FnOnce() + Send + 'static>;

// 本线程上打开着的批。同步调用（`call`、`get`）是同步点：先把同一环境里排队的任务取走，
// 与自己的任务合成一次 JS 线程任务。
thread_local! {
    static OPEN: RefCell<Vec<OpenBatch>> = const { RefCell::new(Vec::new()) };
}

struct OpenBatch {
    id: u64,
    /// 批所属的环境，按 env 指针认。
    env: usize,
    tasks: Arc<Mutex<Vec<Task>>>,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 取走这个环境里所有打开的批排队的任务，按打开顺序排列。
pub(crate) fn take_tasks(env: usize) -> Vec<Task> {
    OPEN.with(|open| {
        let mut tasks = Vec::new();
        for batch in open.borrow().iter().filter(|batch| batch.env == env) {
            let mut queued = batch
                .tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tasks.append(&mut queued);
        }
        tasks
    })
}

/// 一批调用。在创建它的线程上排任务，Drop 时把排队的调用合成一个 JS 线程任务执行一次。
pub struct JsCallBatch {
    env: Arc<EnvHandle>,
    id: u64,
    owner: ThreadId,
    tasks: Arc<Mutex<Vec<Task>>>,
}

impl JsCallBatch {
    /// 在调用线程上开一批。
    pub fn new(env: Arc<EnvHandle>) -> Self {
        let batch = Self {
            env,
            id: next_id(),
            owner: std::thread::current().id(),
            tasks: Arc::new(Mutex::new(Vec::new())),
        };
        OPEN.with(|open| {
            open.borrow_mut().push(OpenBatch {
                id: batch.id,
                env: batch.env.raw() as usize,
                tasks: batch.tasks.clone(),
            });
        });
        batch
    }

    /// 把一个不取返回值的调用排进本批；在别的线程上提交时立即执行。
    pub fn submit(&self, task: impl FnOnce() + Send + 'static) {
        if std::thread::current().id() != self.owner {
            task();
            return;
        }
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Box::new(task));
    }
}

impl Drop for JsCallBatch {
    fn drop(&mut self) {
        OPEN.with(|open| open.borrow_mut().retain(|batch| batch.id != self.id));
        let tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if tasks.is_empty() {
            return;
        }
        let env = self.env.clone();
        if !env.alive() {
            crate::ohos::vk::log(
                "[gpui_ohos] batch dropped: the env is gone, so its queued calls do not run",
            );
            return;
        }
        env.run_and_wait("batch", move || {
            for task in tasks {
                task();
            }
        });
    }
}
