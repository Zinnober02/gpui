//! ability 实例表：每个实例的 ability 对象、context 与 windowStage。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::ohos::js::object::JsObject;

/// 一个 ability 实例。
pub struct AbilityRecord {
    pub id: u64,
    pub ability: JsObject,
    pub context: JsObject,
    pub stage: Mutex<Option<JsObject>>,
    /// 是不是进程里的第一个实例（入口实例）。
    pub entry: bool,
    /// 这个实例拥有的主窗口 id。
    pub window_id: Mutex<Option<String>>,
}

static ABILITIES: OnceLock<Mutex<Vec<Arc<AbilityRecord>>>> = OnceLock::new();
static NEXT_ABILITY: AtomicU64 = AtomicU64::new(1);

fn abilities() -> &'static Mutex<Vec<Arc<AbilityRecord>>> {
    ABILITIES.get_or_init(|| Mutex::new(Vec::new()))
}

/// 登记一个实例。
pub fn create(ability: JsObject, context: JsObject, entry: bool) -> Arc<AbilityRecord> {
    let record = Arc::new(AbilityRecord {
        id: NEXT_ABILITY.fetch_add(1, Ordering::Relaxed),
        ability,
        context,
        stage: Mutex::new(None),
        entry,
        window_id: Mutex::new(None),
    });
    abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(record.clone());
    record
}

/// 按 ability 对象找实例：用 JS 的严格相等比较。必须在 JS 线程上调用。
pub fn by_object(ability: &JsObject) -> Option<Arc<AbilityRecord>> {
    let snapshot = abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    for record in snapshot {
        match record.ability.strict_equals(ability) {
            Ok(true) => return Some(record),
            Ok(false) => {}
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] ability lookup failed: {error}"));
                return None;
            }
        }
    }
    None
}

/// 按编号找实例。
pub fn by_id(id: u64) -> Option<Arc<AbilityRecord>> {
    abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .find(|record| record.id == id)
        .cloned()
}

/// 入口实例。
pub fn entry() -> Option<Arc<AbilityRecord>> {
    abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .find(|record| record.entry)
        .cloned()
}

/// 第一个实例：没有标入口时也拿它顶。
pub fn first() -> Option<Arc<AbilityRecord>> {
    abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .first()
        .cloned()
}

/// 移除一个实例。
pub fn remove(id: u64) -> Option<Arc<AbilityRecord>> {
    let mut table = abilities()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let index = table.iter().position(|record| record.id == id)?;
    Some(table.remove(index))
}
