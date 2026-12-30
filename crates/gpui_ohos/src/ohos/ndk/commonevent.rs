//! 公共事件的 NDK 接口（oh_commonevent.h）。

use std::os::raw::{c_char, c_int};

pub const COMMON_EVENT_POWER_SAVE_MODE_CHANGED: &str = "usual.event.POWER_SAVE_MODE_CHANGED";
pub const COMMON_EVENT_ENTER_HIBERNATE: &str = "usual.event.ENTER_HIBERNATE";

#[repr(C)]
pub struct CommonEventSubscribeInfo {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct CommonEventSubscriber {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct CommonEventRcvData {
    _unused: [u8; 0],
}

/// 收到公共事件时的回调。
pub type CommonEventReceiveCallback = Option<unsafe extern "C" fn(data: *const CommonEventRcvData)>;

#[link(name = "ohcommonevent")]
unsafe extern "C" {
    pub fn OH_CommonEvent_CreateSubscribeInfo(
        events: *const *const c_char,
        events_num: c_int,
    ) -> *mut CommonEventSubscribeInfo;
    pub fn OH_CommonEvent_DestroySubscribeInfo(info: *mut CommonEventSubscribeInfo);
    pub fn OH_CommonEvent_CreateSubscriber(
        info: *const CommonEventSubscribeInfo,
        callback: CommonEventReceiveCallback,
    ) -> *mut CommonEventSubscriber;
    pub fn OH_CommonEvent_DestroySubscriber(subscriber: *mut CommonEventSubscriber);
    pub fn OH_CommonEvent_Subscribe(subscriber: *const CommonEventSubscriber) -> c_int;
    pub fn OH_CommonEvent_GetEventFromRcvData(rcv_data: *const CommonEventRcvData) -> *const c_char;
}
