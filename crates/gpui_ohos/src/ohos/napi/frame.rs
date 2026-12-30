//! 帧泵：vsync 源、帧率范围、交互之后的立即一帧。
//!
//! 平台在自己的线程上画帧，JS 侧只负责告诉它显示准备好了一幅，以及用户刚动过需要尽快画
//! 一帧。帧率范围按显示报的档位设好，所以三个值单独放在一张表里。

use std::os::raw::{c_longlong, c_void};
use std::sync::{Mutex, MutexGuard};

use napi_ohos::sys;

use super::backend;
use super::input_router;
use super::{arkui, log, ndk};
use crate::ohos::js::calls;
use crate::ohos::js::module;
use crate::ohos::js::thread;
use crate::ohos::js::value::{FromJs, JsValue};

/// 回调周期的单位是纳秒，换算成刷新率时用它做分母。
const NANOSECONDS_PER_SECOND: c_longlong = 1_000_000_000;

/// vsync 源的名字；NDK 那条入口要的是它的字节数。
const VSYNC_NAME: &std::ffi::CStr = c"gpui_ohos";

/// 一个 vsync 源。句柄归这一层拥有，销毁写在 Drop 里。
struct Vsync {
    raw: *mut ndk::OH_NativeVSync,
}

impl Vsync {
    /// 向合成器申请一个源；申请不到时给 None。
    fn create() -> Option<Vsync> {
        // SAFETY: 名字是静态存储期的 C 字符串，长度是它自己的字节数。
        let raw = unsafe {
            ndk::OH_NativeVSync_Create(VSYNC_NAME.as_ptr(), VSYNC_NAME.to_bytes().len() as u32)
        };
        if raw.is_null() {
            return None;
        }
        Some(Vsync { raw })
    }

    /// 要下一拍。回调是进程里的函数，数据指针留空。
    fn request_frame(&self) {
        // SAFETY: 句柄非空（构造时就查过）；回调与数据都是静态的，活到进程结束。
        unsafe { ndk::OH_NativeVSync_RequestFrame(self.raw, Some(on_vsync), std::ptr::null_mut()) };
    }

    /// 合成器实际给了多少刷新率；那是帧率的上界。取不到时记一行。
    fn report_period(&self, when: &str) {
        let mut period: c_longlong = 0;
        // SAFETY: 句柄非空，period 是本地的一块；GetPeriod 只读这个源自己的状态。
        let result = unsafe { ndk::OH_NativeVSync_GetPeriod(self.raw, &mut period) };
        if result == 0 && period > 0 {
            log::info(
                log::Component::Frame,
                &format!(
                    "{when} period={period} ns ({} Hz)",
                    NANOSECONDS_PER_SECOND / period
                ),
            );
        } else {
            log::warn(
                log::Component::Frame,
                &format!("{when} GetPeriod result={result} period={period}"),
            );
        }
    }

    /// 设一个帧率范围，返回 NDK 的状态码。
    fn set_expected_rate_range(&self, min: i32, max: i32, expected: i32) -> i32 {
        let mut range = ndk::OH_NativeVSync_ExpectedRateRange { min, max, expected };
        // SAFETY: 句柄非空，range 是本地的一块，调用期间一直活着。
        unsafe { ndk::OH_NativeVSync_SetExpectedFrameRateRange(self.raw, &mut range) }
    }
}

impl Drop for Vsync {
    fn drop(&mut self) {
        // SAFETY: 句柄由 create 交出，只在这一处销毁。
        unsafe { ndk::OH_NativeVSync_Destroy(self.raw) };
    }
}

/// 帧循环拥有的全部跨事件状态：vsync 源与它当前想要的刷新率档位。
struct Pump {
    vsync: Option<Vsync>,
    rate_min: i32,
    rate_max: i32,
    rate_expected: i32,
}

// 句柄只在 ArkUI 线程上建立，之后由回调与导出两侧读；所有读写都在下面那把锁里。
unsafe impl Send for Pump {}

static PUMP: Mutex<Pump> = Mutex::new(Pump {
    vsync: None,
    rate_min: 60,
    rate_max: 120,
    rate_expected: 120,
});

fn pump() -> MutexGuard<'static, Pump> {
    // 锁里只有几个字段的读写，没有会 panic 的代码；真出现了也要继续跑帧循环，一次刷新率
    // 查询不该变成一次进程终止。
    PUMP.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 一拍 vsync，回调在系统的 vsync 线程上。
unsafe extern "C" fn on_vsync(_timestamp: c_longlong, _data: *mut c_void) {
    // 长按的判定不能只在收到事件时做：手指按住不动，事件就不来。判出来的那次长按与这一帧
    // 一起呈现，所以放在 tick 之前。
    // SAFETY: 这个入口不收指针，也没有跨过 FFI 的借用。
    input_router::check_long_press();
    // 帧归平台线程所有；这里只说明显示已经准备好一幅。
    backend::tick();
    // 回调自己也要记：下一拍照旧从这个源发出。
    if let Some(vsync) = pump().vsync.as_ref() {
        vsync.request_frame();
    }
}

/// 交互之后尽快画一帧，而不等下个刷新点；同一帧内的多次请求合并成一次。
pub fn request() {
    // 平台线程负责画，叫它一声就是整个请求。帧不会堆积：来多少请求它也只画一帧。
    backend::tick();
}

/// 给 vsync 源设一个帧率范围（值从显示报的档位来）；非法值只记一行 warn。
pub fn set_rate_range(min: i32, max: i32, expected: i32) {
    let mut state = pump();
    if min > 0 && max >= min && expected > 0 {
        state.rate_min = min;
        state.rate_max = max;
        state.rate_expected = expected;
        log::info(
            log::Component::Frame,
            &format!("range {min}..{max} expected={expected}"),
        );
    } else {
        log::warn(
            log::Component::Frame,
            &format!("ignoring range {min}..{max} expected={expected}"),
        );
    }
}

/// 从显示读刷新率档位，设成帧率范围：档位的最小与最大是范围，面板默认刷新率是期望值。
fn range_from_display(env: sys::napi_env) {
    let Some(handle) = thread::handle_of(env) else {
        log::warn(
            log::Component::Frame,
            "no env handle, the frame rate range stays at its default",
        );
        return;
    };
    let module = match module::load(&handle, "@ohos.display") {
        Ok(module) => module,
        Err(error) => {
            log::warn(
                log::Component::Frame,
                &format!(
                    "display module unavailable, the frame rate range stays at its default: {error}"
                ),
            );
            return;
        }
    };
    let display = match module.call(calls::GET_DEFAULT_DISPLAY_SYNC, &[]) {
        Ok(JsValue::Object(display)) => display,
        Ok(other) => {
            log::warn(
                log::Component::Frame,
                &format!("getDefaultDisplaySync returned {other:?}"),
            );
            return;
        }
        Err(error) => {
            log::warn(
                log::Component::Frame,
                &format!("getDefaultDisplaySync failed: {error}"),
            );
            return;
        }
    };
    let rates = match display
        .get(calls::PROP_SUPPORTED_REFRESH_RATES)
        .and_then(Vec::<f64>::from_js)
    {
        Ok(rates) => rates,
        Err(error) => {
            log::warn(
                log::Component::Frame,
                &format!(
                    "supported refresh rates unreadable, the frame rate range stays at its \
                     default: {error}"
                ),
            );
            return;
        }
    };
    let min = rates.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = rates.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if !min.is_finite() || !max.is_finite() {
        log::warn(
            log::Component::Frame,
            "the display reports no refresh rate, the frame rate range stays at its default",
        );
        return;
    }
    let expected = arkui::display_refresh_rate().map_or(max, f64::from).clamp(min, max);
    set_rate_range(
        min.round() as i32,
        max.round() as i32,
        expected.round() as i32,
    );
}

/// 启动帧回调。幂等：第一个窗口启动它，后来的窗口发现它已经在跑。
pub fn ensure_started(env: sys::napi_env) {
    if pump().vsync.is_some() {
        return;
    }
    range_from_display(env);
    let mut state = pump();
    if state.vsync.is_some() {
        return;
    }
    let Some(vsync) = Vsync::create() else {
        log::error(
            log::Component::Frame,
            "no vsync source; the frame loop cannot start",
        );
        return;
    };
    vsync.report_period("created");
    // 向合成器要一个快的回调节奏；不这么做这一源就停在面板默认值上，把帧率压住。
    let ranged = vsync.set_expected_rate_range(state.rate_min, state.rate_max, state.rate_expected);
    if ranged == 0 {
        log::info(
            log::Component::Frame,
            &format!(
                "requested range {}..{} expected={}",
                state.rate_min, state.rate_max, state.rate_expected
            ),
        );
        vsync.report_period("after-range");
    } else {
        log::warn(
            log::Component::Frame,
            "SetExpectedFrameRateRange unavailable",
        );
    }
    vsync.request_frame();
    state.vsync = Some(vsync);
    log::info(log::Component::Frame, "started");
}

/// 当前请求的帧率范围；建 surface 时要把它交给 XComponent。
pub fn rate_range() -> (i32, i32, i32) {
    let state = pump();
    (state.rate_min, state.rate_max, state.rate_expected)
}
