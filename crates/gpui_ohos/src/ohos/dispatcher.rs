use std::{
    cmp::Ordering,
    collections::{BinaryHeap, VecDeque},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::{
    PlatformDispatcher, Priority, PriorityQueueReceiver, PriorityQueueSender, RunnableVariant,
    ThreadPriority,
};

struct TimerAfter {
    when: Instant,
    runnable: RunnableVariant,
}

impl Ord for TimerAfter {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse for min-heap behavior.
        other.when.cmp(&self.when)
    }
}

impl PartialOrd for TimerAfter {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for TimerAfter {
    fn eq(&self, other: &Self) -> bool {
        self.when.eq(&other.when)
    }
}

impl Eq for TimerAfter {}

/// Main-thread task dispatcher for OHOS.
///
/// OHOS owns the UI thread, so we never block it. Foreground tasks are queued
/// and drained from OhosPlatform::tick, which the frame loop calls once per
/// frame. Timers run on a dedicated thread that pushes due runnables into a
/// ready queue, which that same tick drains.
pub(crate) struct OhosDispatcher {
    main_thread_id: thread::ThreadId,
    main_sender: PriorityQueueSender<RunnableVariant>,
    background_sender: PriorityQueueSender<RunnableVariant>,
    timer_queue: Arc<(Mutex<BinaryHeap<TimerAfter>>, Condvar)>,
    ready_timers: Arc<Mutex<VecDeque<RunnableVariant>>>,
    _timer_thread: thread::JoinHandle<()>,
}

impl OhosDispatcher {
    pub(crate) fn new(main_sender: PriorityQueueSender<RunnableVariant>) -> std::io::Result<Self> {
        let timer_queue: Arc<(Mutex<BinaryHeap<TimerAfter>>, Condvar)> =
            Arc::new((Mutex::new(BinaryHeap::new()), Condvar::new()));
        let ready_timers = Arc::new(Mutex::new(VecDeque::new()));

        // A fixed pool rather than a thread per runnable: gpui reschedules a
        // background future after every poll, so one thread per dispatch is one
        // thread per await step, with no ceiling at all.
        let (background_sender, background_receiver) =
            PriorityQueueReceiver::<RunnableVariant>::new();
        // 上游（gpui 的 ThreadedDispatcher、gpui_linux）只设下限 2、不设上限。
        // `Scope::drop` 走 `PlatformScheduler::block`，会把当前线程 park 掉、不再服务队列；
        // 池子必须留有余量，否则同时 park 的线程占满池子时队列会静默饿死。
        // 设备实测：应用 `Cpus_allowed_list: 0-11`（12 核）。
        let parallelism = thread::available_parallelism().map_or(2, |count| count.get());
        let workers = parallelism.max(2);
        crate::log_line(&format!(
            "background workers={workers} parallelism={parallelism}"
        ));
        for index in 0..workers {
            let receiver = background_receiver.clone();
            let spawned = thread::Builder::new()
                .name(format!("OhosBg{index}"))
                .spawn(move || {
                    let mut receiver = receiver;
                    while let Ok(runnable) = receiver.pop() {
                        runnable.run();
                    }
                });
            match spawned {
                Ok(_) => {}
                Err(error) => {
                    crate::log_line(&format!("background worker {index} did not start: {error}"));
                }
            }
        }

        let timer_queue_thread = timer_queue.clone();
        let ready_timers_thread = ready_timers.clone();
        let timer_thread = thread::Builder::new()
            .name("OhosTimer".to_owned())
            .spawn(move || {
                loop {
                    let (lock, cvar) = &*timer_queue_thread;
                    let mut heap = lock
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());

                    loop {
                        if let Some(next) = heap.peek() {
                            let now = Instant::now();
                            if next.when <= now {
                                break;
                            }
                            let timeout = next.when.saturating_duration_since(now);
                            heap = match cvar.wait_timeout(heap, timeout) {
                                Ok((heap, _)) => heap,
                                Err(poisoned) => poisoned.into_inner().0,
                            };
                        } else {
                            heap = match cvar.wait(heap) {
                                Ok(heap) => heap,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                    }

                    let now = Instant::now();
                    let mut due = VecDeque::new();
                    while let Some(next) = heap.peek() {
                        if next.when > now {
                            break;
                        }
                        if let Some(entry) = heap.pop() {
                            due.push_back(entry.runnable);
                        }
                    }
                    drop(heap);

                    ready_timers_thread
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .append(&mut due);
                }
            })?;

        Ok(Self {
            main_thread_id: thread::current().id(),
            main_sender,
            background_sender,
            timer_queue,
            ready_timers,
            _timer_thread: timer_thread,
        })
    }

    /// Run timers that are already due. Called from the main thread.
    pub(crate) fn run_due_timers(&self) {
        let due = std::mem::take(
            &mut *self
                .ready_timers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for runnable in due {
            runnable.run();
        }
    }
}

impl PlatformDispatcher for OhosDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        match priority {
            #[allow(deprecated)]
            Priority::RealtimeAudio => unreachable!("realtime work uses a dedicated thread"),
            Priority::High | Priority::Medium | Priority::Low => {
                match self.background_sender.send(priority, runnable) {
                    Ok(_) => {}
                    Err(runnable) => {
                        // No worker is left (shutdown). Runnable may be !Send, so it
                        // cannot be dropped here; the process is exiting anyway.
                        std::mem::forget(runnable);
                    }
                }
            }
        }
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority) {
        match self.main_sender.send(priority, runnable) {
            Ok(_) => {}
            Err(runnable) => {
                // The receiver is gone (shutdown). Runnable may be !Send, so we
                // cannot drop it here; the process is exiting anyway.
                std::mem::forget(runnable);
            }
        }
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let (lock, cvar) = &*self.timer_queue;
        let mut heap = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        heap.push(TimerAfter {
            when: Instant::now() + duration,
            runnable,
        });
        cvar.notify_one();
    }

    fn spawn_dedicated_thread(
        &self,
        name: String,
        priority: ThreadPriority,
        body: Box<dyn FnOnce() + Send>,
    ) -> anyhow::Result<()> {
        thread::Builder::new().name(name).spawn(move || {
            match priority {
                ThreadPriority::Normal
                | ThreadPriority::UserInteractive
                | ThreadPriority::Utility => {}
                ThreadPriority::High => set_high_thread_priority(),
            }
            body();
        })?;
        Ok(())
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// 专用线程按优先级抬升：只有 High 用 SCHED_FIFO，没有权限时记一行就继续。
fn set_high_thread_priority() {
    use std::mem::MaybeUninit;

    // SAFETY: sched_param 全零初始化之后每个成员都有效。
    let mut param = unsafe { MaybeUninit::<libc::sched_param>::zeroed().assume_init() };
    param.sched_priority = 65;
    // SAFETY: 当前线程存活，param 已按 SCHED_FIFO 初始化。
    let result =
        unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
    if result != 0 {
        super::vk::log(&format!(
            "[gpui_ohos] 设置实时线程优先级失败：{}",
            std::io::Error::from_raw_os_error(result)
        ));
    }
}
