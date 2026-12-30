//! 不可恢复的失败：就地终止进程。
//!
//! 判据是继续跑下去还有没有意义：应用主入口没登记、surface id 含 NUL、JS 线程上有人等别的
//! 线程、env 已经失效、投递被拒或等待的结果丢了，这些情况下进程活着但做不了任何事，而只剩
//! 一半功能的进程比没能起来的进程更难查。其余失败都可恢复，走日志加返回，调用方拿到错误
//! 继续。

use super::log;

fn component(where_: Where) -> log::Component {
    match where_ {
        Where::Init => log::Component::Init,
    }
}

/// 谁在终止。它只影响日志的 tag，不影响行为。
#[derive(Clone, Copy)]
pub enum Where {
    Init,
}

/// 记下原因，然后就地终止。两行日志是有意的：第一行说出了什么事，第二行说为什么不再
/// 往下跑，只看其中一行都不足以判断。
pub fn stop(where_: Where, reason: &str) -> ! {
    log::line(component(where_), log::Level::Error, reason);
    log::line(
        component(where_),
        log::Level::Error,
        "stopping the process: a half-working process is worse than one that never started",
    );
    std::process::abort()
}
