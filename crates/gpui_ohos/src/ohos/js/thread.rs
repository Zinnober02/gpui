//! JS 线程网关：其它线程把任务投到 JS 线程执行，同步等待时阻塞调用方。
//!
//! JS 线程不等待任何其它线程：`invoke_and_wait` 在 JS 线程上被调用时记日志并终止进程，
//! 相互等待因此无从出现。

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use napi_ohos::sys;

use crate::ohos::js::batch;
use crate::ohos::js::error::JsError;

/// 正在等 JS 线程的其它线程数。JS 线程上的任何阻塞入口都要先看它。
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// 按 env 指针索引的全部环境。
static ENVS: OnceLock<Mutex<HashMap<usize, Arc<EnvHandle>>>> = OnceLock::new();

fn envs() -> &'static Mutex<HashMap<usize, Arc<EnvHandle>>> {
    ENVS.get_or_init(|| Mutex::new(HashMap::new()))
}

type Task = Box<dyn FnOnce() + Send + 'static>;

/// 网关函数与线程安全函数共用的名字，长度按字节数给。
const GATEWAY_NAME: &std::ffi::CStr = c"gpuiJsGateway";

/// 一个 NAPI 环境与它的任务队列。
pub struct EnvHandle {
    env: sys::napi_env,
    /// 装这个环境的线程：只有它是这个环境的 JS 线程。
    thread: ThreadId,
    tsfn: Mutex<sys::napi_threadsafe_function>,
    alive: AtomicBool,
    /// 待执行的任务。投递只往这里排一条，线程安全函数那边只负责叫醒 JS 线程；环境销毁时
    /// 在这里一次性丢掉，闭包与它捕获的东西跟着释放。
    queue: Mutex<VecDeque<Task>>,
    /// 登记在案的引用：清理钩子在 JS 线程上按这张表释放全部 `napi_ref`。
    references: Mutex<HashMap<usize, sys::napi_ref>>,
    /// 加载过的模块对象，按模块名缓存。
    pub modules: StdMutex<HashMap<String, crate::ohos::js::object::JsObject>>,
    /// 模板交来的 @kit 工厂表。
    pub kit_factories: StdMutex<Option<crate::ohos::js::object::JsObject>>,
    /// 应用上下文（applicationContext）。
    pub application_context: StdMutex<Option<crate::ohos::js::object::JsObject>>,
}

// SAFETY: 句柄只在 JS 线程上使用，跨线程传递的只有这个包装与任务。
unsafe impl Send for EnvHandle {}
unsafe impl Sync for EnvHandle {}

impl EnvHandle {
    /// 底下的 env 指针。只在 JS 线程上解引用。
    pub fn raw(&self) -> sys::napi_env {
        self.env
    }

    /// 环境是否还活着。
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// 当前线程是不是这个环境的 JS 线程。
    pub fn on_js_thread(&self) -> bool {
        self.thread == std::thread::current().id()
    }

    /// 环境已经失效时给错误：此后任何调用都不再触碰这个 env。
    pub fn require_alive(&self, what: &str) -> Result<(), JsError> {
        if self.alive() {
            Ok(())
        } else {
            Err(JsError::new(format!("{what}: the JS environment is gone")))
        }
    }

    /// 记下一个刚建好的引用，清理钩子按这张表释放它。
    pub(crate) fn note_reference(&self, reference: sys::napi_ref) {
        self.references
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(reference as usize, reference);
    }

    /// 释放一个引用：先从表里摘下来，摘到才删；清理钩子已经释放过的不再碰。
    ///
    /// 收引用地址的数值形式：释放跑在 JS 线程上的任务里，闭包要能跨线程传递。
    pub(crate) fn release_reference(&self, reference: usize) {
        let known = self
            .references
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&reference);
        if known.is_some() {
            // SAFETY: 引用由 from_raw 建立，只释放一次。
            unsafe { sys::napi_delete_reference(self.env, reference as sys::napi_ref) };
        }
    }
}

/// 装一个环境：建任务队列，登记清理钩子。必须在 JS 线程上调用。
pub fn install_env(env: sys::napi_env) -> Result<Arc<EnvHandle>, JsError> {
    let handle = Arc::new(EnvHandle {
        env,
        thread: std::thread::current().id(),
        tsfn: Mutex::new(std::ptr::null_mut()),
        alive: AtomicBool::new(true),
        queue: Mutex::new(VecDeque::new()),
        references: Mutex::new(HashMap::new()),
        modules: StdMutex::new(HashMap::new()),
        kit_factories: StdMutex::new(None),
        application_context: StdMutex::new(None),
    });
    let tsfn = create_queue(env)?;
    *handle
        .tsfn
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = tsfn;
    envs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(env as usize, handle.clone());
    let data = Arc::into_raw(handle.clone()) as *mut c_void;
    let status = unsafe { sys::napi_add_env_cleanup_hook(env, Some(on_env_cleanup), data) };
    if status != sys::Status::napi_ok {
        // SAFETY: 登记失败时 data 仍归本函数，取回所有权放掉。
        drop(unsafe { Arc::from_raw(data as *const EnvHandle) });
        envs()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(env as usize));
        let tsfn = std::mem::replace(
            &mut *handle
                .tsfn
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            std::ptr::null_mut(),
        );
        if !tsfn.is_null() {
            // SAFETY: 句柄来自 create_queue，只释放这一次。
            unsafe {
                sys::napi_release_threadsafe_function(
                    tsfn,
                    sys::ThreadsafeFunctionReleaseMode::abort,
                )
            };
        }
        return Err(JsError::new("the env cleanup hook could not be registered"));
    }
    Ok(handle)
}

/// 按 env 指针找回它的句柄。
pub fn handle_of(env: sys::napi_env) -> Option<Arc<EnvHandle>> {
    envs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&(env as usize))
        .cloned()
}

unsafe extern "C" fn on_env_cleanup(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: data 由 install_env 用 Arc::into_raw 交出，只在这里取回。
    let handle = unsafe { Arc::from_raw(data as *const EnvHandle) };
    handle.alive.store(false, Ordering::Release);
    envs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&(handle.env as usize));
    // 登记表里的引用在 JS 线程上一次性释放：此后任何调用检查失效标志并返回错误。
    let references: Vec<sys::napi_ref> = handle
        .references
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain()
        .map(|(_, reference)| reference)
        .collect();
    for reference in references {
        // SAFETY: 引用由 from_raw 建立，只释放一次。
        unsafe { sys::napi_delete_reference(handle.env, reference) };
    }
    // 还没跑的任务跟着环境一起丢掉，它们的闭包与捕获的东西在这里释放。
    handle
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let tsfn = std::mem::replace(
        &mut *handle
            .tsfn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        std::ptr::null_mut(),
    );
    if !tsfn.is_null() {
        // SAFETY: 句柄来自 create_queue，只释放这一次。
        unsafe {
            sys::napi_release_threadsafe_function(tsfn, sys::ThreadsafeFunctionReleaseMode::abort)
        };
    }
}

unsafe extern "C" fn gateway_function(
    _env: sys::napi_env,
    _info: sys::napi_callback_info,
) -> sys::napi_value {
    std::ptr::null_mut()
}

fn create_queue(env: sys::napi_env) -> Result<sys::napi_threadsafe_function, JsError> {
    let name = GATEWAY_NAME.to_bytes();
    let mut function: sys::napi_value = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_create_function(
            env,
            GATEWAY_NAME.as_ptr(),
            name.len() as isize,
            Some(gateway_function),
            std::ptr::null_mut(),
            &mut function,
        )
    };
    if status != sys::Status::napi_ok {
        return Err(JsError::new("the gateway function could not be created"));
    }
    let mut name_value: sys::napi_value = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_create_string_utf8(
            env,
            GATEWAY_NAME.as_ptr(),
            name.len() as isize,
            &mut name_value,
        )
    };
    if status != sys::Status::napi_ok {
        return Err(JsError::new("the gateway name could not be created"));
    }
    let mut tsfn: sys::napi_threadsafe_function = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_create_threadsafe_function(
            env,
            function,
            std::ptr::null_mut(),
            name_value,
            0,
            1,
            std::ptr::null_mut(),
            None,
            std::ptr::null_mut(),
            Some(on_task),
            &mut tsfn,
        )
    };
    if status != sys::Status::napi_ok || tsfn.is_null() {
        return Err(JsError::new("the gateway queue could not be created"));
    }
    Ok(tsfn)
}

/// 每个任务一个 handle scope：任务在 scope 里跑，scope 关掉之后交回结果。
fn run_in_scope<R>(env: sys::napi_env, task: impl FnOnce() -> R) -> Result<R, JsError> {
    let mut scope: sys::napi_handle_scope = std::ptr::null_mut();
    let status = unsafe { sys::napi_open_handle_scope(env, &mut scope) };
    if status != sys::Status::napi_ok || scope.is_null() {
        // 没有自己的 handle scope 就会把句柄留在外层作用域里，任务不在这里执行。
        return Err(JsError::new(format!(
            "no handle scope for a js task (status {status})"
        )));
    }
    let value = task();
    unsafe { sys::napi_close_handle_scope(env, scope) };
    Ok(value)
}

unsafe extern "C" fn on_task(
    env: sys::napi_env,
    _js_callback: sys::napi_value,
    _context: *mut c_void,
    _data: *mut c_void,
) {
    let Some(handle) = handle_of(env) else {
        return;
    };
    // 一次唤醒把排着的任务全部做完：投递方只叫醒一次，唤醒与任务之间不再有先后关系。
    let tasks: Vec<Task> = handle
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain(..)
        .collect();
    for task in tasks {
        if let Err(error) = run_in_scope(env, task) {
            crate::ohos::vk::log(&format!("[gpui_ohos] {error}; the task is dropped"));
        }
    }
}

impl EnvHandle {
    /// 在 JS 线程上执行并等结果：已经在 JS 线程上就地执行，否则投过去等。
    ///
    /// 这是同步点：本线程上打开的批先把排队的调用一起做掉，与这次调用共用一次等待。
    pub fn run_and_wait<R: Send + 'static>(
        &self,
        what: &str,
        task: impl FnOnce() -> R + Send + 'static,
    ) -> R {
        if !self.alive() {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] js task {what} cannot run: the env is gone"
            ));
            std::process::abort();
        }
        let queued = batch::take_tasks(self.env as usize);
        let combined = move || {
            for queued_task in queued {
                queued_task();
            }
            task()
        };
        if self.on_js_thread() {
            return match run_in_scope(self.env, combined) {
                Ok(value) => value,
                Err(error) => {
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] js task {what} cannot run: {error}"
                    ));
                    std::process::abort();
                }
            };
        }
        self.invoke_and_wait(what, combined)
    }

    /// 把任务投到 JS 线程，不等待。
    pub fn invoke(&self, what: &str, task: impl FnOnce() + Send + 'static) {
        if !self.alive() {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] js task {what} dropped: the env is gone"
            ));
            return;
        }
        if self.on_js_thread() {
            if let Err(error) = run_in_scope(self.env, task) {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] js task {what} cannot run: {error}"
                ));
            }
            return;
        }
        self.post(what, Box::new(task));
    }

    /// 投递并阻塞等待结果。JS 线程上调用会终止进程。
    pub fn invoke_and_wait<R: Send + 'static>(
        &self,
        what: &str,
        task: impl FnOnce() -> R + Send + 'static,
    ) -> R {
        if self.on_js_thread() {
            refuse_wait_on_js_thread(what);
        }
        if !self.alive() {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] js task {what} cannot run: the env is gone"
            ));
            std::process::abort();
        }
        // 用 std 的通道阻塞：等待方可能正处在 futures 的 block_on 里，再套一层 block_on 会触发
        // 「cannot execute `LocalPool` executor from within another executor」。
        let (sender, receiver) = std::sync::mpsc::channel();
        let label = what.to_string();
        // 计数先加再投递：任务排进去的那一刻 JS 线程就可能跑到，计数为 0 会让它的阻塞入口
        // 以为没人在等。
        WAITING.fetch_add(1, Ordering::SeqCst);
        let posted = self.post(
            what,
            Box::new(move || {
                if sender.send(task()).is_err() {
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] js task {label} finished after its waiter was gone"
                    ));
                }
            }),
        );
        if !posted {
            WAITING.fetch_sub(1, Ordering::SeqCst);
            crate::ohos::vk::log(&format!("[gpui_ohos] js task {what} could not be posted"));
            std::process::abort();
        }
        let result = receiver.recv();
        WAITING.fetch_sub(1, Ordering::SeqCst);
        match result {
            Ok(value) => value,
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] js task {what} lost its result: {error}"
                ));
                std::process::abort();
            }
        }
    }

    /// 把任务排进本地队列并叫醒 JS 线程；投递被拒时把刚排进去的那一条取回丢掉。
    fn post(&self, what: &str, task: Task) -> bool {
        let tsfn = *self
            .tsfn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if tsfn.is_null() {
            crate::ohos::vk::log(&format!("[gpui_ohos] js task {what} has no queue"));
            return false;
        }
        // 队列锁一直握到投递返回：取回失败的那一条时队尾仍是它自己。
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(task);
        // SAFETY: 载荷在本地队列里，线程安全函数的回调只带一个空指针。
        let status = unsafe {
            sys::napi_call_threadsafe_function(
                tsfn,
                std::ptr::null_mut(),
                sys::ThreadsafeFunctionCallMode::nonblocking,
            )
        };
        if status != sys::Status::napi_ok {
            drop(queue.pop_back());
            drop(queue);
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] js task {what} was refused by the queue (status {status})"
            ));
            return false;
        }
        true
    }
}

/// JS 线程上的阻塞入口：任何在 JS 线程上等别的线程的调用都在这里终止进程。
fn refuse_wait_on_js_thread(what: &str) -> ! {
    let waiting = js_thread_waiting();
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] js task {what} waited from the JS thread; the JS thread never waits \
         on another thread, and {waiting} other thread(s) are waiting for it"
    ));
    std::process::abort()
}

/// JS 线程是否在等待别的线程：任何新增的阻塞入口都要看这个数。
pub fn js_thread_waiting() -> bool {
    WAITING.load(Ordering::SeqCst) > 0
}
