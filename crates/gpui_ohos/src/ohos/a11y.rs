//! 无障碍：把 gpui 的 AccessKit 树经 ArkUI accessibility provider 交给系统读屏。
//!
//! 系统在 IPC 线程上按 elementId 逐节点拉取，所以这里保存最新一份 TreeUpdate，
//! 并在树的存续期间把 NodeId 换成 int32。

#![allow(non_camel_case_types, non_snake_case)]

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::A11yCallbacks;
use crate::accesskit::{
    Action, ActionData, ActionRequest, Node, NodeId, Role, TextPosition, TextSelection, Toggled,
    TreeId, TreeUpdate,
};

const RESULT_SUCCESSFUL: i32 = 0;
const RESULT_FAILED: i32 = -1;
const RESULT_BAD_PARAMETER: i32 = -2;

const SEARCH_PREDECESSORS: i32 = 1;
const SEARCH_SIBLINGS: i32 = 2;
const SEARCH_CHILDREN: i32 = 4;
const SEARCH_RECURSIVE_CHILDREN: i32 = 8;

const FOCUS_TYPE_INPUT: i32 = 1;
const FOCUS_TYPE_ACCESSIBILITY: i32 = 2;

const DIRECTION_FORWARD: i32 = 0x10;
const DIRECTION_BACKWARD: i32 = 0x20;

const ACTION_CLICK: i32 = 0x10;
const ACTION_GAIN_ACCESSIBILITY_FOCUS: i32 = 0x40;
const ACTION_CLEAR_ACCESSIBILITY_FOCUS: i32 = 0x80;
const ACTION_SCROLL_FORWARD: i32 = 0x100;
const ACTION_SCROLL_BACKWARD: i32 = 0x200;
const ACTION_SELECT_TEXT: i32 = 0x2000;
const ACTION_SET_TEXT: i32 = 0x4000;

const EVENT_CLICKED: i32 = 0x1;
const EVENT_TEXT_UPDATE: i32 = 0x10;
const EVENT_PAGE_CONTENT_UPDATE: i32 = 0x800;
const EVENT_ACCESSIBILITY_FOCUSED: i32 = 0x8000;
const EVENT_ACCESSIBILITY_FOCUS_CLEARED: i32 = 0x10000;

/// 根节点在 ArkUI 这一侧的父 id，指南写明的固定值。
const ROOT_PARENT_ID: i32 = -2100000;
#[repr(C)]
struct ArkUI_AccessibilityProvider {
    _unused: [u8; 0],
}

#[repr(C)]
struct ArkUI_AccessibilityElementInfo {
    _unused: [u8; 0],
}

#[repr(C)]
struct ArkUI_AccessibilityElementInfoList {
    _unused: [u8; 0],
}

#[repr(C)]
struct ArkUI_AccessibilityEventInfo {
    _unused: [u8; 0],
}

#[repr(C)]
struct ArkUI_AccessibilityActionArguments {
    _unused: [u8; 0],
}

#[repr(C)]
struct ArkUI_AccessibleAction {
    action_type: i32,
    description: *const c_char,
}

#[repr(C)]
struct ArkUI_AccessibleRect {
    left_top_x: i32,
    left_top_y: i32,
    right_bottom_x: i32,
    right_bottom_y: i32,
}

#[repr(C)]
struct ArkUI_AccessibleRangeInfo {
    min: f64,
    max: f64,
    current: f64,
}

#[repr(C)]
struct ArkUI_AccessibleGridInfo {
    row_count: i32,
    column_count: i32,
    selection_mode: i32,
}

#[repr(C)]
struct ArkUI_AccessibleGridItemInfo {
    heading: bool,
    selected: bool,
    column_index: i32,
    row_index: i32,
    column_span: i32,
    row_span: i32,
}

type FindNodeInfosById = unsafe extern "C" fn(
    *const c_char,
    i64,
    i32,
    i32,
    *mut ArkUI_AccessibilityElementInfoList,
) -> i32;
type FindNodeInfosByText = unsafe extern "C" fn(
    *const c_char,
    i64,
    *const c_char,
    i32,
    *mut ArkUI_AccessibilityElementInfoList,
) -> i32;
type FindFocusedNode =
    unsafe extern "C" fn(*const c_char, i64, i32, i32, *mut ArkUI_AccessibilityElementInfo) -> i32;
type FindNextFocusNode =
    unsafe extern "C" fn(*const c_char, i64, i32, i32, *mut ArkUI_AccessibilityElementInfo) -> i32;
type ExecuteAction = unsafe extern "C" fn(
    *const c_char,
    i64,
    i32,
    *mut ArkUI_AccessibilityActionArguments,
    i32,
) -> i32;
type ClearFocusedNode = unsafe extern "C" fn(*const c_char) -> i32;
type GetCursorPosition = unsafe extern "C" fn(*const c_char, i64, i32, *mut i32) -> i32;

#[repr(C)]
struct ArkUI_AccessibilityProviderCallbacksWithInstance {
    find_accessibility_node_infos_by_id: Option<FindNodeInfosById>,
    find_accessibility_node_infos_by_text: Option<FindNodeInfosByText>,
    find_focused_accessibility_node: Option<FindFocusedNode>,
    find_next_focus_accessibility_node: Option<FindNextFocusNode>,
    execute_accessibility_action: Option<ExecuteAction>,
    clear_focused_focus_accessibility_node: Option<ClearFocusedNode>,
    get_accessibility_node_cursor_position: Option<GetCursorPosition>,
}
#[link(name = "ace_ndk.z")]
unsafe extern "C" {
    fn OH_ArkUI_AccessibilityProvider_Create(node: *mut c_void)
    -> *mut ArkUI_AccessibilityProvider;
    fn OH_ArkUI_AccessibilityProvider_Dispose(provider: *mut ArkUI_AccessibilityProvider);
    fn OH_ArkUI_AccessibilityProviderRegisterCallbackWithInstance(
        instance_id: *const c_char,
        provider: *mut ArkUI_AccessibilityProvider,
        callbacks: *mut ArkUI_AccessibilityProviderCallbacksWithInstance,
    ) -> i32;
    fn OH_ArkUI_SendAccessibilityAsyncEvent(
        provider: *mut ArkUI_AccessibilityProvider,
        event: *mut ArkUI_AccessibilityEventInfo,
        callback: Option<unsafe extern "C" fn(i32)>,
    );
    fn OH_ArkUI_AddAndGetAccessibilityElementInfo(
        list: *mut ArkUI_AccessibilityElementInfoList,
    ) -> *mut ArkUI_AccessibilityElementInfo;
    fn OH_ArkUI_CreateAccessibilityElementInfo() -> *mut ArkUI_AccessibilityElementInfo;
    fn OH_ArkUI_DestoryAccessibilityElementInfo(element: *mut ArkUI_AccessibilityElementInfo);
    fn OH_ArkUI_CreateAccessibilityEventInfo() -> *mut ArkUI_AccessibilityEventInfo;
    fn OH_ArkUI_DestoryAccessibilityEventInfo(event: *mut ArkUI_AccessibilityEventInfo);
    fn OH_ArkUI_AccessibilityEventSetEventType(
        event: *mut ArkUI_AccessibilityEventInfo,
        event_type: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityEventSetRequestFocusId(
        event: *mut ArkUI_AccessibilityEventInfo,
        request_focus_id: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityEventSetElementInfo(
        event: *mut ArkUI_AccessibilityEventInfo,
        element: *mut ArkUI_AccessibilityElementInfo,
    ) -> i32;
    fn OH_ArkUI_FindAccessibilityActionArgumentByKey(
        arguments: *mut ArkUI_AccessibilityActionArguments,
        key: *const c_char,
        value: *mut *mut c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetElementId(
        element: *mut ArkUI_AccessibilityElementInfo,
        element_id: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetParentId(
        element: *mut ArkUI_AccessibilityElementInfo,
        parent_id: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetComponentType(
        element: *mut ArkUI_AccessibilityElementInfo,
        component_type: *const c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetContents(
        element: *mut ArkUI_AccessibilityElementInfo,
        contents: *const c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetHintText(
        element: *mut ArkUI_AccessibilityElementInfo,
        hint_text: *const c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetAccessibilityText(
        element: *mut ArkUI_AccessibilityElementInfo,
        accessibility_text: *const c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetAccessibilityDescription(
        element: *mut ArkUI_AccessibilityElementInfo,
        description: *const c_char,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetChildNodeIds(
        element: *mut ArkUI_AccessibilityElementInfo,
        child_count: i32,
        child_node_ids: *mut i64,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetOperationActions(
        element: *mut ArkUI_AccessibilityElementInfo,
        operation_count: i32,
        operation_actions: *mut ArkUI_AccessibleAction,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetScreenRect(
        element: *mut ArkUI_AccessibilityElementInfo,
        screen_rect: *mut ArkUI_AccessibleRect,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetCheckable(
        element: *mut ArkUI_AccessibilityElementInfo,
        checkable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetChecked(
        element: *mut ArkUI_AccessibilityElementInfo,
        checked: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetFocusable(
        element: *mut ArkUI_AccessibilityElementInfo,
        focusable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetFocused(
        element: *mut ArkUI_AccessibilityElementInfo,
        is_focused: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetVisible(
        element: *mut ArkUI_AccessibilityElementInfo,
        is_visible: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetAccessibilityFocused(
        element: *mut ArkUI_AccessibilityElementInfo,
        accessibility_focused: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetSelected(
        element: *mut ArkUI_AccessibilityElementInfo,
        selected: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetClickable(
        element: *mut ArkUI_AccessibilityElementInfo,
        clickable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetLongClickable(
        element: *mut ArkUI_AccessibilityElementInfo,
        long_clickable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetEnabled(
        element: *mut ArkUI_AccessibilityElementInfo,
        is_enabled: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetIsPassword(
        element: *mut ArkUI_AccessibilityElementInfo,
        is_password: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetScrollable(
        element: *mut ArkUI_AccessibilityElementInfo,
        scrollable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetEditable(
        element: *mut ArkUI_AccessibilityElementInfo,
        editable: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetIsHint(
        element: *mut ArkUI_AccessibilityElementInfo,
        is_hint: bool,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetRangeInfo(
        element: *mut ArkUI_AccessibilityElementInfo,
        range_info: *mut ArkUI_AccessibleRangeInfo,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetGridInfo(
        element: *mut ArkUI_AccessibilityElementInfo,
        grid_info: *mut ArkUI_AccessibleGridInfo,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetGridItemInfo(
        element: *mut ArkUI_AccessibilityElementInfo,
        grid_item_info: *mut ArkUI_AccessibleGridItemInfo,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetSelectedTextStart(
        element: *mut ArkUI_AccessibilityElementInfo,
        selected_text_start: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetSelectedTextEnd(
        element: *mut ArkUI_AccessibilityElementInfo,
        selected_text_end: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetCurrentItemIndex(
        element: *mut ArkUI_AccessibilityElementInfo,
        current_item_index: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetItemCount(
        element: *mut ArkUI_AccessibilityElementInfo,
        item_count: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetStartItemIndex(
        element: *mut ArkUI_AccessibilityElementInfo,
        start_item_index: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetEndItemIndex(
        element: *mut ArkUI_AccessibilityElementInfo,
        end_item_index: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetAccessibilityOffset(
        element: *mut ArkUI_AccessibilityElementInfo,
        offset: i32,
    ) -> i32;
    fn OH_ArkUI_AccessibilityElementInfoSetAccessibilityLevel(
        element: *mut ArkUI_AccessibilityElementInfo,
        accessibility_level: *const c_char,
    ) -> i32;
}
/// 一棵树里能直接查询的索引，随快照一起换掉。
struct TreeIndex {
    /// NodeId 在 `TreeUpdate::nodes` 里的下标。
    slots: HashMap<NodeId, usize>,
    /// 先序顺序，`findNextFocusAccessibilityNode` 按它取下一个。
    order: Vec<NodeId>,
    parents: HashMap<NodeId, NodeId>,
}

impl TreeIndex {
    fn empty() -> TreeIndex {
        TreeIndex {
            slots: HashMap::new(),
            order: Vec::new(),
            parents: HashMap::new(),
        }
    }

    fn build(update: &TreeUpdate) -> TreeIndex {
        let mut slots = HashMap::new();
        for (slot, (id, _node)) in update.nodes.iter().enumerate() {
            slots.insert(*id, slot);
        }
        let mut parents = HashMap::new();
        for (id, node) in &update.nodes {
            for child in node.children() {
                parents.insert(*child, *id);
            }
        }
        let root = update.tree.as_ref().map_or(NodeId(0), |tree| tree.root);
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        collect_preorder(root, update, &slots, &mut seen, &mut order);
        // 快照里不在根之下的节点也要进顺序表，否则先序查询看不到它们。
        for (id, _node) in &update.nodes {
            if seen.contains(id) {
                continue;
            }
            collect_preorder(*id, update, &slots, &mut seen, &mut order);
        }
        TreeIndex {
            slots,
            order,
            parents,
        }
    }
}

fn collect_preorder(
    id: NodeId,
    update: &TreeUpdate,
    slots: &HashMap<NodeId, usize>,
    seen: &mut HashSet<NodeId>,
    order: &mut Vec<NodeId>,
) {
    let Some(slot) = slots.get(&id).copied() else {
        return;
    };
    if !seen.insert(id) {
        return;
    }
    order.push(id);
    for child in update.nodes[slot].1.children() {
        collect_preorder(*child, update, slots, seen, order);
    }
}

struct SurfaceA11y {
    /// `ArkUI_AccessibilityProvider` 的地址，跨线程只当数字传。
    provider: usize,
    snapshot: Option<TreeUpdate>,
    index: TreeIndex,
    ids: HashMap<NodeId, i32>,
    node_ids: HashMap<i32, NodeId>,
    /// 回收的 int32 编号，新节点先用它们。
    free_ids: Vec<i32>,
    next_id: i32,
    callbacks: Option<Arc<Mutex<A11yCallbacks>>>,
    active: bool,
    /// 适配层自己记的无障碍焦点，与 AccessKit 的 `focus`（输入焦点）分开。
    accessibility_focus: Option<NodeId>,
    /// 上一次快照的输入焦点，换快照时比较用。
    last_focus: Option<NodeId>,
    /// 上一次快照里各节点的文本，值变了才发 `TEXT_UPDATE`。
    last_texts: HashMap<NodeId, String>,
}

impl SurfaceA11y {
    fn new() -> SurfaceA11y {
        let mut ids = HashMap::new();
        let mut node_ids = HashMap::new();
        ids.insert(NodeId(0), 0);
        node_ids.insert(0, NodeId(0));
        SurfaceA11y {
            provider: 0,
            snapshot: None,
            index: TreeIndex::empty(),
            ids,
            node_ids,
            free_ids: Vec::new(),
            next_id: 1,
            callbacks: None,
            active: false,
            accessibility_focus: None,
            last_focus: None,
            last_texts: HashMap::new(),
        }
    }

    fn root_id(&self) -> NodeId {
        self.snapshot
            .as_ref()
            .and_then(|update| update.tree.as_ref().map(|tree| tree.root))
            .unwrap_or(NodeId(0))
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        let slot = *self.index.slots.get(&id)?;
        let update = self.snapshot.as_ref()?;
        update.nodes.get(slot).map(|(_, node)| node)
    }

    /// NodeId 对应的 int32 编号；新节点接一个没用过的。
    fn id_of(&mut self, id: NodeId) -> i32 {
        if let Some(existing) = self.ids.get(&id) {
            return *existing;
        }
        let assigned = match self.free_ids.pop() {
            Some(free) => free,
            None => {
                let next = self.next_id;
                self.next_id += 1;
                next
            }
        };
        self.ids.insert(id, assigned);
        self.node_ids.insert(assigned, id);
        assigned
    }

    /// 系统给的 elementId 换成树里的节点；-1 与 0 是根。
    fn resolve(&self, element_id: i64) -> Option<NodeId> {
        if self.snapshot.is_none() {
            return None;
        }
        let id = if element_id == -1 {
            self.root_id()
        } else {
            let key = i32::try_from(element_id).ok()?;
            *self.node_ids.get(&key)?
        };
        if self.index.slots.contains_key(&id) {
            Some(id)
        } else {
            None
        }
    }
}

static SURFACES: OnceLock<Mutex<HashMap<String, Arc<Mutex<SurfaceA11y>>>>> = OnceLock::new();

fn surfaces() -> MutexGuard<'static, HashMap<String, Arc<Mutex<SurfaceA11y>>>> {
    SURFACES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 按 surface id 取状态，没有就建一份：`set_callbacks` 与 `tree_update` 都可能早于 `attach`。
fn surface(surface_id: &str) -> Arc<Mutex<SurfaceA11y>> {
    let mut table = surfaces();
    if let Some(state) = table.get(surface_id) {
        return state.clone();
    }
    let state = Arc::new(Mutex::new(SurfaceA11y::new()));
    table.insert(surface_id.to_string(), state.clone());
    state
}

fn all_surfaces() -> Vec<Arc<Mutex<SurfaceA11y>>> {
    surfaces().values().cloned().collect()
}

fn lock_surface(state: &Mutex<SurfaceA11y>) -> MutexGuard<'_, SurfaceA11y> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_callbacks(callbacks: &Mutex<A11yCallbacks>) -> MutexGuard<'_, A11yCallbacks> {
    callbacks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn log(message: &str) {
    super::vk::log(&format!("[gpui_ohos] a11y {message}"));
}

/// 回调的 instanceId 找回状态；查不到返回 None 并记一行。
fn callback_surface(instance_id: *const c_char) -> Option<Arc<Mutex<SurfaceA11y>>> {
    if instance_id.is_null() {
        log("callback without instance id");
        return None;
    }
    // SAFETY: 回调收到的是注册时那份 instanceId 字符串，由系统持有。
    let id = unsafe { CStr::from_ptr(instance_id) };
    let Ok(id) = id.to_str() else {
        log("callback with non-utf8 instance id");
        return None;
    };
    let table = surfaces();
    match table.get(id) {
        Some(state) => Some(state.clone()),
        None => {
            log(&format!("callback for unknown instance {id}"));
            None
        }
    }
}
type ElementStringSetter =
    unsafe extern "C" fn(*mut ArkUI_AccessibilityElementInfo, *const c_char) -> i32;
type ElementBoolSetter = unsafe extern "C" fn(*mut ArkUI_AccessibilityElementInfo, bool) -> i32;
type ElementIntSetter = unsafe extern "C" fn(*mut ArkUI_AccessibilityElementInfo, i32) -> i32;

fn set_element_string(
    element: *mut ArkUI_AccessibilityElementInfo,
    setter: ElementStringSetter,
    value: &str,
) {
    let Ok(text) = CString::new(value) else {
        log("a11y text holds a NUL");
        return;
    };
    let result = unsafe { setter(element, text.as_ptr()) };
    if result != RESULT_SUCCESSFUL {
        log(&format!("a11y string setter failed code={result}"));
    }
}

fn set_element_bool(
    element: *mut ArkUI_AccessibilityElementInfo,
    setter: ElementBoolSetter,
    value: bool,
) {
    let result = unsafe { setter(element, value) };
    if result != RESULT_SUCCESSFUL {
        log(&format!("a11y bool setter failed code={result}"));
    }
}

fn set_element_int(
    element: *mut ArkUI_AccessibilityElementInfo,
    setter: ElementIntSetter,
    value: i32,
) {
    let result = unsafe { setter(element, value) };
    if result != RESULT_SUCCESSFUL {
        log(&format!("a11y int setter failed code={result}"));
    }
}

/// 组件类型字符串。NDK 没有公开取值清单，这里的写法沿用 Flutter 引擎的常量。
fn component_type(role: Role, is_root: bool) -> &'static str {
    if is_root {
        return "root";
    }
    if role == Role::Button || role == Role::DefaultButton {
        return "Button";
    }
    if role == Role::CheckBox || role == Role::MenuItemCheckBox {
        return "Checkbox";
    }
    if role == Role::Switch {
        return "Toggle";
    }
    if role == Role::RadioButton || role == Role::MenuItemRadio {
        return "Radio";
    }
    if role == Role::TextInput
        || role == Role::SearchInput
        || role == Role::EmailInput
        || role == Role::NumberInput
        || role == Role::PhoneNumberInput
        || role == Role::UrlInput
        || role == Role::DateInput
        || role == Role::DateTimeInput
        || role == Role::WeekInput
        || role == Role::MonthInput
        || role == Role::TimeInput
        || role == Role::PasswordInput
        || role == Role::EditableComboBox
    {
        return "TextInput";
    }
    if role == Role::MultilineTextInput {
        return "TextArea";
    }
    if role == Role::Image {
        return "Image";
    }
    if role == Role::Slider || role == Role::SpinButton {
        return "Slider";
    }
    if role == Role::List || role == Role::ListBox {
        return "List";
    }
    if role == Role::ListItem
        || role == Role::ListBoxOption
        || role == Role::TreeItem
        || role == Role::MenuItem
        || role == Role::Tab
    {
        return "ListItem";
    }
    if role == Role::Grid
        || role == Role::Table
        || role == Role::TreeGrid
        || role == Role::LayoutTable
    {
        return "Grid";
    }
    if role == Role::Cell
        || role == Role::GridCell
        || role == Role::Row
        || role == Role::RowGroup
        || role == Role::LayoutTableCell
        || role == Role::LayoutTableRow
    {
        return "GridItem";
    }
    if role == Role::Heading
        || role == Role::Label
        || role == Role::TextRun
        || role == Role::Paragraph
    {
        return "Text";
    }
    if role == Role::ScrollView
        || role == Role::ScrollBar
        || role == Role::Pane
        || role == Role::Splitter
    {
        return "Scroll";
    }
    if role == Role::Link {
        return "Link";
    }
    if role == Role::Header {
        return "Header";
    }
    if role == Role::ProgressIndicator || role == Role::Meter {
        return "Progress";
    }
    // 剩下的角色没有专用语义，统一报 View。
    "View"
}

fn role_is_editable(role: Role) -> bool {
    role == Role::TextInput
        || role == Role::MultilineTextInput
        || role == Role::PasswordInput
        || role == Role::SearchInput
        || role == Role::EmailInput
        || role == Role::NumberInput
        || role == Role::PhoneNumberInput
        || role == Role::UrlInput
        || role == Role::EditableComboBox
}

fn is_scrollable(node: &Node) -> bool {
    node.supports_action(Action::ScrollUp)
        || node.supports_action(Action::ScrollDown)
        || node.supports_action(Action::ScrollLeft)
        || node.supports_action(Action::ScrollRight)
}

fn is_focusable(node: &Node) -> bool {
    node.supports_action(Action::Focus)
        || node.supports_action(Action::Click)
        || role_is_editable(node.role())
}

/// List 容器在屏幕上的首项与末项位置。AccessKit 没有单独的可见区间字段，快照里子项的
/// `position_in_set` 就是当前这一屏上的那几项，虚拟列表只把屏幕上的项建进树里。
fn visible_item_range(state: &SurfaceA11y, node_id: NodeId) -> Option<(i32, i32)> {
    let node = state.node(node_id)?;
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for child in node.children() {
        let Some(position) = state.node(*child).and_then(|child| child.position_in_set()) else {
            continue;
        };
        first = Some(first.map_or(position, |current| current.min(position)));
        last = Some(last.map_or(position, |current| current.max(position)));
    }
    Some((i32::try_from(first?).ok()?, i32::try_from(last?).ok()?))
}

/// 节点在 `SetOperationActions` 里报的动作，描述文字沿用 Flutter 引擎的中文短语。
fn operation_actions(node: &Node) -> Vec<ArkUI_AccessibleAction> {
    let mut actions = Vec::new();
    actions.push(ArkUI_AccessibleAction {
        action_type: ACTION_GAIN_ACCESSIBILITY_FOCUS,
        description: c"获取焦点".as_ptr(),
    });
    actions.push(ArkUI_AccessibleAction {
        action_type: ACTION_CLEAR_ACCESSIBILITY_FOCUS,
        description: c"清除焦点".as_ptr(),
    });
    if node.supports_action(Action::Click) {
        actions.push(ArkUI_AccessibleAction {
            action_type: ACTION_CLICK,
            description: c"点击操作".as_ptr(),
        });
    }
    if is_scrollable(node) {
        actions.push(ArkUI_AccessibleAction {
            action_type: ACTION_SCROLL_FORWARD,
            description: c"向上滑动".as_ptr(),
        });
        actions.push(ArkUI_AccessibleAction {
            action_type: ACTION_SCROLL_BACKWARD,
            description: c"向下滑动".as_ptr(),
        });
    }
    if role_is_editable(node.role()) {
        actions.push(ArkUI_AccessibleAction {
            action_type: ACTION_SELECT_TEXT,
            description: c"文本选择".as_ptr(),
        });
        actions.push(ArkUI_AccessibleAction {
            action_type: ACTION_SET_TEXT,
            description: c"文本内容设置".as_ptr(),
        });
    }
    actions
}
/// 把快照里的一个节点填进 `ArkUI_AccessibilityElementInfo`。
///
/// 内存归属由调用方决定：查询回调里节点归 `elementList`，事件里的节点自己 `Destory`。
fn fill_element(
    element: *mut ArkUI_AccessibilityElementInfo,
    state: &SurfaceA11y,
    id: NodeId,
    is_root: bool,
) {
    let Some(node) = state.node(id) else {
        log(&format!("fill_element: no node for {id:?}"));
        return;
    };
    let Some(element_id) = state.ids.get(&id).copied() else {
        log(&format!("fill_element: no element id for {id:?}"));
        return;
    };
    set_element_int(
        element,
        OH_ArkUI_AccessibilityElementInfoSetElementId,
        element_id,
    );
    let parent_id = if is_root {
        Some(ROOT_PARENT_ID)
    } else {
        state
            .index
            .parents
            .get(&id)
            .and_then(|parent| state.ids.get(parent).copied())
    };
    match parent_id {
        Some(parent_id) => set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetParentId,
            parent_id,
        ),
        None => log(&format!("fill_element: no parent element id for {id:?}")),
    }
    set_element_string(
        element,
        OH_ArkUI_AccessibilityElementInfoSetComponentType,
        component_type(node.role(), is_root),
    );
    if let Some(label) = node.label() {
        set_element_string(
            element,
            OH_ArkUI_AccessibilityElementInfoSetAccessibilityText,
            label,
        );
    }
    if let Some(value) = node.value() {
        set_element_string(element, OH_ArkUI_AccessibilityElementInfoSetContents, value);
    }
    if let Some(description) = node.description() {
        set_element_string(
            element,
            OH_ArkUI_AccessibilityElementInfoSetAccessibilityDescription,
            description,
        );
    }
    if let Some(placeholder) = node.placeholder() {
        set_element_string(
            element,
            OH_ArkUI_AccessibilityElementInfoSetHintText,
            placeholder,
        );
        set_element_bool(element, OH_ArkUI_AccessibilityElementInfoSetIsHint, true);
    }
    if let Some(bounds) = node.bounds() {
        // AccessKit 的 bounds 已经是物理像素、原点是窗口内容区；ArkUI 拿宿主组件的位置
        // 与缩放自己换算，所以这里只取整。
        let mut rect = ArkUI_AccessibleRect {
            left_top_x: bounds.x0.round() as i32,
            left_top_y: bounds.y0.round() as i32,
            right_bottom_x: bounds.x1.round() as i32,
            right_bottom_y: bounds.y1.round() as i32,
        };
        let result = unsafe { OH_ArkUI_AccessibilityElementInfoSetScreenRect(element, &mut rect) };
        if result != RESULT_SUCCESSFUL {
            log(&format!("a11y screen rect failed code={result}"));
        }
    }
    let mut child_ids: Vec<i64> = node
        .children()
        .iter()
        .filter_map(|child| state.ids.get(child).copied())
        .map(i64::from)
        .collect();
    if !child_ids.is_empty() {
        let child_count = i32::try_from(child_ids.len()).unwrap_or(i32::MAX);
        let result = unsafe {
            OH_ArkUI_AccessibilityElementInfoSetChildNodeIds(
                element,
                child_count,
                child_ids.as_mut_ptr(),
            )
        };
        if result != RESULT_SUCCESSFUL {
            log(&format!("a11y child ids failed code={result}"));
        }
    }
    // 每个节点都写可识别、可聚焦与动作表：ArkUI 按这几项判定它是不是有效节点。
    // 指南示例里根节点写 no，这里写 yes，根自己也要被读屏定位到。
    set_element_string(
        element,
        OH_ArkUI_AccessibilityElementInfoSetAccessibilityLevel,
        "yes",
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetAccessibilityFocused,
        state.accessibility_focus == Some(id),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetFocusable,
        is_focusable(node),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetFocused,
        state
            .snapshot
            .as_ref()
            .is_some_and(|update| update.focus == id),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetEnabled,
        !node.is_disabled(),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetVisible,
        !node.is_hidden(),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetClickable,
        node.supports_action(Action::Click),
    );
    set_element_bool(
        element,
        OH_ArkUI_AccessibilityElementInfoSetLongClickable,
        false,
    );
    if let Some(selected) = node.is_selected() {
        set_element_bool(
            element,
            OH_ArkUI_AccessibilityElementInfoSetSelected,
            selected,
        );
    }
    if let Some(toggled) = node.toggled() {
        set_element_bool(element, OH_ArkUI_AccessibilityElementInfoSetCheckable, true);
        set_element_bool(
            element,
            OH_ArkUI_AccessibilityElementInfoSetChecked,
            matches!(toggled, Toggled::True),
        );
    }
    let role = node.role();
    if role_is_editable(role) {
        set_element_bool(element, OH_ArkUI_AccessibilityElementInfoSetEditable, true);
    }
    if role == Role::PasswordInput {
        set_element_bool(
            element,
            OH_ArkUI_AccessibilityElementInfoSetIsPassword,
            true,
        );
    }
    if is_scrollable(node) {
        set_element_bool(
            element,
            OH_ArkUI_AccessibilityElementInfoSetScrollable,
            true,
        );
    }
    if let Some(current) = node.numeric_value() {
        let mut range = ArkUI_AccessibleRangeInfo {
            min: node.min_numeric_value().unwrap_or(current),
            max: node.max_numeric_value().unwrap_or(current),
            current,
        };
        let result = unsafe { OH_ArkUI_AccessibilityElementInfoSetRangeInfo(element, &mut range) };
        if result != RESULT_SUCCESSFUL {
            log(&format!("a11y range info failed code={result}"));
        }
    }
    if let (Some(row_count), Some(column_count)) = (node.row_count(), node.column_count()) {
        let mut grid = ArkUI_AccessibleGridInfo {
            row_count: i32::try_from(row_count).unwrap_or(i32::MAX),
            column_count: i32::try_from(column_count).unwrap_or(i32::MAX),
            selection_mode: if node.is_multiselectable() { 1 } else { 0 },
        };
        let result = unsafe { OH_ArkUI_AccessibilityElementInfoSetGridInfo(element, &mut grid) };
        if result != RESULT_SUCCESSFUL {
            log(&format!("a11y grid info failed code={result}"));
        }
    }
    if node.row_index().is_some() || node.column_index().is_some() {
        let column_index = node
            .column_index()
            .and_then(|index| i32::try_from(index).ok());
        let row_index = node.row_index().and_then(|index| i32::try_from(index).ok());
        match (column_index, row_index) {
            (Some(column_index), Some(row_index)) => {
                let mut item = ArkUI_AccessibleGridItemInfo {
                    heading: role == Role::Heading,
                    selected: node.is_selected().unwrap_or(false),
                    column_index,
                    row_index,
                    // AccessKit 没写跨度时按一格算，与它自己的跨度缺省一致。
                    column_span: node
                        .column_span()
                        .and_then(|span| i32::try_from(span).ok())
                        .unwrap_or(1),
                    row_span: node
                        .row_span()
                        .and_then(|span| i32::try_from(span).ok())
                        .unwrap_or(1),
                };
                let result =
                    unsafe { OH_ArkUI_AccessibilityElementInfoSetGridItemInfo(element, &mut item) };
                if result != RESULT_SUCCESSFUL {
                    log(&format!("a11y grid item info failed code={result}"));
                }
            }
            (column_index, row_index) => log(&format!(
                "fill_element: {id:?} has no usable grid position row={row_index:?} column={column_index:?}"
            )),
        }
    }
    if let Some(position) = node.position_in_set() {
        set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetCurrentItemIndex,
            i32::try_from(position).unwrap_or(i32::MAX),
        );
    }
    if let Some(size) = node.size_of_set() {
        set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetItemCount,
            i32::try_from(size).unwrap_or(i32::MAX),
        );
    }
    if role == Role::List || role == Role::ListBox {
        if let Some((start_index, end_index)) = visible_item_range(state, id) {
            set_element_int(
                element,
                OH_ArkUI_AccessibilityElementInfoSetStartItemIndex,
                start_index,
            );
            set_element_int(
                element,
                OH_ArkUI_AccessibilityElementInfoSetEndItemIndex,
                end_index,
            );
        }
    }
    if let Some(offset) = node.scroll_y() {
        set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetAccessibilityOffset,
            offset as i32,
        );
    }
    if let Some(selection) = node.text_selection() {
        set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetSelectedTextStart,
            i32::try_from(selection.focus.character_index).unwrap_or(i32::MAX),
        );
        set_element_int(
            element,
            OH_ArkUI_AccessibilityElementInfoSetSelectedTextEnd,
            i32::try_from(selection.anchor.character_index).unwrap_or(i32::MAX),
        );
    }
    let mut actions = operation_actions(node);
    let action_count = i32::try_from(actions.len()).unwrap_or(i32::MAX);
    let result = unsafe {
        OH_ArkUI_AccessibilityElementInfoSetOperationActions(
            element,
            action_count,
            actions.as_mut_ptr(),
        )
    };
    if result != RESULT_SUCCESSFUL {
        log(&format!("a11y operation actions failed code={result}"));
    }
}
const KEY_SET_TEXT: &CStr = c"setText";
const KEY_SELECT_TEXT_BEGIN: &CStr = c"selectTextBegin";
const KEY_SELECT_TEXT_END: &CStr = c"selectTextEnd";

fn children_of(state: &SurfaceA11y, id: NodeId) -> Vec<NodeId> {
    state
        .node(id)
        .map(|node| node.children().to_vec())
        .unwrap_or_default()
}

fn push_subtree(state: &SurfaceA11y, id: NodeId, out: &mut Vec<NodeId>) {
    if !state.index.slots.contains_key(&id) {
        return;
    }
    out.push(id);
    for child in children_of(state, id) {
        push_subtree(state, child, out);
    }
}

fn is_focus_candidate(state: &SurfaceA11y, id: NodeId) -> bool {
    state
        .node(id)
        .is_some_and(|node| is_focusable(node) && !node.is_hidden())
}

fn action_argument(
    arguments: *mut ArkUI_AccessibilityActionArguments,
    key: &CStr,
) -> Option<String> {
    if arguments.is_null() {
        return None;
    }
    let mut value: *mut c_char = std::ptr::null_mut();
    let result = unsafe {
        OH_ArkUI_FindAccessibilityActionArgumentByKey(arguments, key.as_ptr(), &mut value)
    };
    if result != RESULT_SUCCESSFUL || value.is_null() {
        return None;
    }
    // SAFETY: 值指向 ArkUI 内部缓冲，这次回调期间有效。
    let value = unsafe { CStr::from_ptr(value) };
    value.to_str().ok().map(str::to_string)
}

fn action_request(target: NodeId, action: Action, data: Option<ActionData>) -> ActionRequest {
    ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: target,
        data,
    }
}

/// 动作排到平台线程去调 gpui 的回调：回调在 IPC 线程上，不能直接进 gpui。
fn dispatch(callbacks: Arc<Mutex<A11yCallbacks>>, request: ActionRequest) {
    super::post(move |_platform| {
        let callbacks = lock_callbacks(&callbacks);
        (callbacks.action)(request);
    });
}

unsafe extern "C" fn event_sent(error_code: i32) {
    if error_code != 0 {
        log(&format!("event delivery failed code={error_code}"));
    }
}

/// 建一份事件节点填上属性，发出去后按指南立即销毁。
fn send_event(state: &Arc<Mutex<SurfaceA11y>>, node: NodeId, event_type: i32, request_focus: bool) {
    let guard = lock_surface(state);
    if guard.provider == 0 {
        return;
    }
    let provider = guard.provider as *mut ArkUI_AccessibilityProvider;
    let element = unsafe { OH_ArkUI_CreateAccessibilityElementInfo() };
    if element.is_null() {
        log(&format!("event type={event_type}: no element info"));
        return;
    }
    fill_element(element, &guard, node, node == guard.root_id());
    let event = unsafe { OH_ArkUI_CreateAccessibilityEventInfo() };
    if event.is_null() {
        log(&format!("event type={event_type}: no event info"));
        unsafe { OH_ArkUI_DestoryAccessibilityElementInfo(element) };
        return;
    }
    let mut result = unsafe { OH_ArkUI_AccessibilityEventSetEventType(event, event_type) };
    if result == RESULT_SUCCESSFUL {
        result = unsafe { OH_ArkUI_AccessibilityEventSetElementInfo(event, element) };
    }
    if result == RESULT_SUCCESSFUL && request_focus {
        if let Some(element_id) = guard.ids.get(&node).copied() {
            result = unsafe { OH_ArkUI_AccessibilityEventSetRequestFocusId(event, element_id) };
        } else {
            log(&format!(
                "event: no element id for {node:?}; focus not requested"
            ));
        }
    }
    if result == RESULT_SUCCESSFUL {
        unsafe { OH_ArkUI_SendAccessibilityAsyncEvent(provider, event, Some(event_sent)) };
    } else {
        log(&format!(
            "event type={event_type} build failed code={result}"
        ));
    }
    unsafe {
        OH_ArkUI_DestoryAccessibilityEventInfo(event);
        OH_ArkUI_DestoryAccessibilityElementInfo(element);
    }
}

/// 换快照时要发的事件，出了锁再发。
struct PendingEvent {
    node: NodeId,
    event_type: i32,
    request_focus: bool,
}

fn node_text(node: &Node) -> String {
    let label = node.label().unwrap_or("");
    let value = node.value().unwrap_or("");
    if label.is_empty() {
        value.to_string()
    } else if value.is_empty() {
        label.to_string()
    } else {
        format!("{label} {value}")
    }
}
/// 用新快照换掉旧的，并把要发的事件算出来；事件出了锁再由调用方发。
fn apply_update(state: &mut SurfaceA11y, update: TreeUpdate) -> Vec<PendingEvent> {
    let previous_nodes: HashSet<NodeId> = state.index.slots.keys().copied().collect();
    let had_snapshot = state.snapshot.is_some();
    let old_focus = state.last_focus;
    let old_texts = std::mem::take(&mut state.last_texts);
    let root = update.tree.as_ref().map_or(NodeId(0), |tree| tree.root);
    let index = TreeIndex::build(&update);
    state.snapshot = Some(update);
    state.index = index;
    let mut events = Vec::new();
    // 已经离开树的节点，编号回收给后来的节点用。
    let gone: Vec<NodeId> = previous_nodes
        .iter()
        .filter(|id| !state.index.slots.contains_key(*id))
        .copied()
        .collect();
    for id in gone {
        if let Some(freed) = state.ids.remove(&id) {
            state.node_ids.remove(&freed);
            if freed != 0 {
                state.free_ids.push(freed);
            }
        }
    }
    // 编号按先序顺序分下去，读屏按 elementId 递增遍历时顺序与树一致。
    let order = state.index.order.clone();
    for id in &order {
        state.id_of(*id);
    }
    if state.ids.get(&root) != Some(&0) {
        log(&format!("tree root {root:?} does not hold element id 0"));
    }
    let new_nodes = order
        .iter()
        .filter(|id| !previous_nodes.contains(*id))
        .count();
    if had_snapshot && new_nodes > 0 {
        events.push(PendingEvent {
            node: root,
            event_type: EVENT_PAGE_CONTENT_UPDATE,
            request_focus: false,
        });
    }
    // 无障碍焦点指向的节点没了就清掉。
    if let Some(focused) = state.accessibility_focus {
        if !state.index.slots.contains_key(&focused) {
            state.accessibility_focus = None;
        }
    }
    let new_focus = state.snapshot.as_ref().map(|update| update.focus);
    state.last_focus = new_focus;
    if had_snapshot && new_focus != old_focus {
        if let Some(previous) = old_focus {
            if state.index.slots.contains_key(&previous) {
                events.push(PendingEvent {
                    node: previous,
                    event_type: EVENT_ACCESSIBILITY_FOCUS_CLEARED,
                    request_focus: false,
                });
            }
        }
        if let Some(current) = new_focus {
            if state.index.slots.contains_key(&current) {
                events.push(PendingEvent {
                    node: current,
                    event_type: EVENT_ACCESSIBILITY_FOCUSED,
                    request_focus: true,
                });
            }
        }
    }
    let mut texts = HashMap::new();
    for id in &order {
        let Some(node) = state.node(*id) else {
            continue;
        };
        let text = node_text(node);
        if had_snapshot {
            if let Some(previous) = old_texts.get(id) {
                if *previous != text {
                    events.push(PendingEvent {
                        node: *id,
                        event_type: EVENT_TEXT_UPDATE,
                        request_focus: false,
                    });
                }
            }
        }
        texts.insert(*id, text);
    }
    state.last_texts = texts;
    events
}

fn send_events(state: &Arc<Mutex<SurfaceA11y>>, events: Vec<PendingEvent>) {
    for event in events {
        send_event(state, event.node, event.event_type, event.request_focus);
    }
}

/// 读屏开始工作：还没有快照就向 gpui 要一份初始树。
fn activate(state: &Arc<Mutex<SurfaceA11y>>) {
    let callbacks = lock_surface(state).callbacks.clone();
    let Some(callbacks) = callbacks else {
        log("activation without callbacks");
        return;
    };
    let initial = {
        let callbacks = lock_callbacks(&callbacks);
        (callbacks.activation)()
    };
    let Some(initial) = initial else {
        log("activation returned no tree");
        return;
    };
    let events = {
        let mut guard = lock_surface(state);
        guard.active = true;
        apply_update(&mut guard, initial)
    };
    send_events(state, events);
}

fn deactivate(state: &Arc<Mutex<SurfaceA11y>>) {
    let callbacks = {
        let mut guard = lock_surface(state);
        guard.active = false;
        guard.snapshot = None;
        guard.index = TreeIndex::empty();
        guard.ids.clear();
        guard.node_ids.clear();
        guard.ids.insert(NodeId(0), 0);
        guard.node_ids.insert(0, NodeId(0));
        guard.free_ids.clear();
        guard.next_id = 1;
        guard.accessibility_focus = None;
        guard.last_focus = None;
        guard.last_texts.clear();
        guard.callbacks.clone()
    };
    if let Some(callbacks) = callbacks {
        let callbacks = lock_callbacks(&callbacks);
        (callbacks.deactivation)();
    }
}
/// 快照为空时向 gpui 要一次初始树：系统第一次来查时读屏刚连上。
fn ensure_snapshot(state: &Arc<Mutex<SurfaceA11y>>) {
    let needs_tree = lock_surface(state).snapshot.is_none();
    if needs_tree {
        activate(state);
    }
}

/// 一次查询要返回的节点集合，按检索模式的位组合取。
/// 目标节点排在最前：ArkUI 取列表首项当结果。
fn selected_nodes(state: &SurfaceA11y, target: NodeId, mode: i32) -> Vec<NodeId> {
    let mut nodes = vec![target];
    if mode & SEARCH_PREDECESSORS != 0 {
        let mut current = state.index.parents.get(&target).copied();
        while let Some(parent) = current {
            nodes.push(parent);
            current = state.index.parents.get(&parent).copied();
        }
    }
    if mode & SEARCH_SIBLINGS != 0 {
        if let Some(parent) = state.index.parents.get(&target).copied() {
            for sibling in children_of(state, parent) {
                if sibling != target {
                    nodes.push(sibling);
                }
            }
        }
    }
    if mode & SEARCH_RECURSIVE_CHILDREN != 0 {
        for child in children_of(state, target) {
            push_subtree(state, child, &mut nodes);
        }
        return nodes;
    }
    if mode & SEARCH_CHILDREN != 0 {
        nodes.extend(children_of(state, target));
    }
    nodes
}
unsafe extern "C" fn findAccessibilityNodeInfosById(
    instance_id: *const c_char,
    element_id: i64,
    mode: i32,
    request_id: i32,
    element_list: *mut ArkUI_AccessibilityElementInfoList,
) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    if element_list.is_null() {
        log("findAccessibilityNodeInfosById: list is null");
        return RESULT_BAD_PARAMETER;
    }
    ensure_snapshot(&state);
    let guard = lock_surface(&state);
    let Some(target) = guard.resolve(element_id) else {
        log(&format!(
            "findAccessibilityNodeInfosById: no node for element {element_id} mode={mode} request={request_id}"
        ));
        return RESULT_FAILED;
    };
    let root = guard.root_id();
    let nodes = selected_nodes(&guard, target, mode);
    for id in nodes {
        let element = unsafe { OH_ArkUI_AddAndGetAccessibilityElementInfo(element_list) };
        if element.is_null() {
            log("findAccessibilityNodeInfosById: no element info");
            return RESULT_FAILED;
        }
        fill_element(element, &guard, id, id == root);
    }
    RESULT_SUCCESSFUL
}

unsafe extern "C" fn findAccessibilityNodeInfosByText(
    instance_id: *const c_char,
    element_id: i64,
    text: *const c_char,
    request_id: i32,
    element_list: *mut ArkUI_AccessibilityElementInfoList,
) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    if element_list.is_null() || text.is_null() {
        log("findAccessibilityNodeInfosByText: null parameter");
        return RESULT_BAD_PARAMETER;
    }
    ensure_snapshot(&state);
    let guard = lock_surface(&state);
    let Ok(needle) = (unsafe { CStr::from_ptr(text) }).to_str() else {
        return RESULT_BAD_PARAMETER;
    };
    if guard.snapshot.is_none() {
        log(&format!(
            "findAccessibilityNodeInfosByText: no tree request={request_id}"
        ));
        return RESULT_FAILED;
    }
    if needle.is_empty() {
        return RESULT_SUCCESSFUL;
    }
    let needle = needle.to_lowercase();
    let root = guard.root_id();
    let scope = guard.resolve(element_id).unwrap_or(root);
    let mut searched = Vec::new();
    push_subtree(&guard, scope, &mut searched);
    for id in searched {
        let Some(node) = guard.node(id) else {
            continue;
        };
        let mut texts: Vec<&str> = Vec::new();
        if let Some(label) = node.label() {
            texts.push(label);
        }
        if let Some(value) = node.value() {
            texts.push(value);
        }
        if let Some(description) = node.description() {
            texts.push(description);
        }
        if !texts
            .iter()
            .any(|candidate| candidate.to_lowercase().contains(&needle))
        {
            continue;
        }
        let element = unsafe { OH_ArkUI_AddAndGetAccessibilityElementInfo(element_list) };
        if element.is_null() {
            log("findAccessibilityNodeInfosByText: no element info");
            return RESULT_FAILED;
        }
        fill_element(element, &guard, id, id == root);
    }
    RESULT_SUCCESSFUL
}

unsafe extern "C" fn findFocusedAccessibilityNode(
    instance_id: *const c_char,
    element_id: i64,
    focus_type: i32,
    request_id: i32,
    element_info: *mut ArkUI_AccessibilityElementInfo,
) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    if element_info.is_null() {
        log("findFocusedAccessibilityNode: element info is null");
        return RESULT_BAD_PARAMETER;
    }
    ensure_snapshot(&state);
    let guard = lock_surface(&state);
    let Some(update) = guard.snapshot.as_ref() else {
        return RESULT_FAILED;
    };
    let root = guard.root_id();
    let focused = if focus_type == FOCUS_TYPE_INPUT {
        Some(update.focus)
    } else if focus_type == FOCUS_TYPE_ACCESSIBILITY {
        guard.accessibility_focus
    } else {
        log(&format!(
            "findFocusedAccessibilityNode: focus type {focus_type} request={request_id} element={element_id}"
        ));
        return RESULT_BAD_PARAMETER;
    };
    let Some(focused) = focused else {
        return RESULT_FAILED;
    };
    if !guard.index.slots.contains_key(&focused) {
        return RESULT_FAILED;
    }
    fill_element(element_info, &guard, focused, focused == root);
    RESULT_SUCCESSFUL
}

unsafe extern "C" fn findNextFocusAccessibilityNode(
    instance_id: *const c_char,
    element_id: i64,
    direction: i32,
    request_id: i32,
    element_info: *mut ArkUI_AccessibilityElementInfo,
) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    if element_info.is_null() {
        log("findNextFocusAccessibilityNode: element info is null");
        return RESULT_BAD_PARAMETER;
    }
    ensure_snapshot(&state);
    let guard = lock_surface(&state);
    let Some(target) = guard.resolve(element_id) else {
        log(&format!(
            "findNextFocusAccessibilityNode: no node for element {element_id} request={request_id}"
        ));
        return RESULT_FAILED;
    };
    let order = &guard.index.order;
    let Some(position) = order.iter().position(|id| *id == target) else {
        return RESULT_FAILED;
    };
    let next = if direction == DIRECTION_FORWARD {
        order
            .iter()
            .skip(position + 1)
            .find(|id| is_focus_candidate(&guard, **id))
            .copied()
    } else if direction == DIRECTION_BACKWARD {
        order
            .iter()
            .take(position)
            .rev()
            .find(|id| is_focus_candidate(&guard, **id))
            .copied()
    } else {
        log(&format!(
            "findNextFocusAccessibilityNode: direction {direction} request={request_id}"
        ));
        return RESULT_BAD_PARAMETER;
    };
    let Some(next) = next else {
        return RESULT_FAILED;
    };
    let root = guard.root_id();
    fill_element(element_info, &guard, next, next == root);
    RESULT_SUCCESSFUL
}
unsafe extern "C" fn executeAccessibilityAction(
    instance_id: *const c_char,
    element_id: i64,
    action: i32,
    action_arguments: *mut ArkUI_AccessibilityActionArguments,
    request_id: i32,
) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    ensure_snapshot(&state);
    let (target, callbacks, element_value) = {
        let mut guard = lock_surface(&state);
        let Some(target) = guard.resolve(element_id) else {
            log(&format!(
                "executeAccessibilityAction: no node for element {element_id} action={action} request={request_id}"
            ));
            return RESULT_FAILED;
        };
        // 适配层的无障碍焦点跟着系统下发的焦点动作走，下一次查询要能读到它。
        if action == ACTION_GAIN_ACCESSIBILITY_FOCUS {
            guard.accessibility_focus = Some(target);
        } else if action == ACTION_CLEAR_ACCESSIBILITY_FOCUS {
            if guard.accessibility_focus == Some(target) {
                guard.accessibility_focus = None;
            }
        }
        let element_value = if action == ACTION_SET_TEXT {
            action_argument(action_arguments, KEY_SET_TEXT)
        } else {
            None
        };
        (target, guard.callbacks.clone(), element_value)
    };
    let selection = if action == ACTION_SELECT_TEXT {
        let begin = action_argument(action_arguments, KEY_SELECT_TEXT_BEGIN);
        let end = action_argument(action_arguments, KEY_SELECT_TEXT_END);
        match (begin, end) {
            (Some(begin), Some(end)) => match (begin.parse::<usize>(), end.parse::<usize>()) {
                (Ok(anchor), Ok(focus)) => Some((anchor, focus)),
                (anchor, focus) => {
                    log(&format!(
                        "executeAccessibilityAction: selection offsets not numeric begin={begin:?} end={end:?} parsed={anchor:?},{focus:?}"
                    ));
                    None
                }
            },
            (begin, end) => {
                log(&format!(
                    "executeAccessibilityAction: selectTextBegin or selectTextEnd missing begin={begin:?} end={end:?}"
                ));
                None
            }
        }
    } else {
        None
    };
    let request = if action == ACTION_CLICK {
        Some(action_request(target, Action::Click, None))
    } else if action == ACTION_GAIN_ACCESSIBILITY_FOCUS {
        Some(action_request(target, Action::Focus, None))
    } else if action == ACTION_CLEAR_ACCESSIBILITY_FOCUS {
        Some(action_request(target, Action::Blur, None))
    } else if action == ACTION_SCROLL_FORWARD {
        Some(action_request(target, Action::ScrollDown, None))
    } else if action == ACTION_SCROLL_BACKWARD {
        Some(action_request(target, Action::ScrollUp, None))
    } else if action == ACTION_SET_TEXT {
        match element_value {
            Some(value) => Some(action_request(
                target,
                Action::SetValue,
                Some(ActionData::Value(value.into_boxed_str())),
            )),
            None => {
                log(&format!(
                    "executeAccessibilityAction: setText missing request={request_id}"
                ));
                None
            }
        }
    } else if action == ACTION_SELECT_TEXT {
        selection.map(|(anchor, focus)| {
            action_request(
                target,
                Action::SetTextSelection,
                Some(ActionData::SetTextSelection(TextSelection {
                    anchor: TextPosition {
                        node: target,
                        character_index: anchor,
                    },
                    focus: TextPosition {
                        node: target,
                        character_index: focus,
                    },
                })),
            )
        })
    } else {
        None
    };
    match request {
        Some(request) => match callbacks {
            Some(callbacks) => dispatch(callbacks, request),
            None => {
                log(&format!(
                    "executeAccessibilityAction: no callbacks for {instance_id:?} request={request_id}"
                ));
                return RESULT_FAILED;
            }
        },
        None => {
            log(&format!(
                "executeAccessibilityAction: unsupported action {action} element={element_id} request={request_id}"
            ));
            return RESULT_FAILED;
        }
    }
    if action == ACTION_CLICK {
        send_event(&state, target, EVENT_CLICKED, false);
    }
    RESULT_SUCCESSFUL
}

unsafe extern "C" fn clearFocusedFocusAccessibilityNode(instance_id: *const c_char) -> i32 {
    let Some(state) = callback_surface(instance_id) else {
        return RESULT_BAD_PARAMETER;
    };
    lock_surface(&state).accessibility_focus = None;
    RESULT_SUCCESSFUL
}

unsafe extern "C" fn getAccessibilityNodeCursorPosition(
    instance_id: *const c_char,
    element_id: i64,
    request_id: i32,
    index: *mut i32,
) -> i32 {
    if callback_surface(instance_id).is_none() {
        return RESULT_BAD_PARAMETER;
    }
    if index.is_null() {
        log("getAccessibilityNodeCursorPosition: index is null");
        return RESULT_BAD_PARAMETER;
    }
    // AccessKit 没有光标位置，答 0。
    unsafe { *index = 0 };
    log(&format!(
        "getAccessibilityNodeCursorPosition: element={element_id} request={request_id} answered 0"
    ));
    RESULT_SUCCESSFUL
}

fn callbacks_table() -> ArkUI_AccessibilityProviderCallbacksWithInstance {
    ArkUI_AccessibilityProviderCallbacksWithInstance {
        find_accessibility_node_infos_by_id: Some(findAccessibilityNodeInfosById),
        find_accessibility_node_infos_by_text: Some(findAccessibilityNodeInfosByText),
        find_focused_accessibility_node: Some(findFocusedAccessibilityNode),
        find_next_focus_accessibility_node: Some(findNextFocusAccessibilityNode),
        execute_accessibility_action: Some(executeAccessibilityAction),
        clear_focused_focus_accessibility_node: Some(clearFocusedFocusAccessibilityNode),
        get_accessibility_node_cursor_position: Some(getAccessibilityNodeCursorPosition),
    }
}
/// 建 provider 并注册回调。建不出或注册失败只记日志：这个 surface 没有无障碍，渲染照常。
pub fn attach(node: *mut c_void, surface_id: &str) {
    let state = surface(surface_id);
    // surface 每次重新显示都会再走一次 created 回调，回调只需注册一次。
    if lock_surface(&state).provider != 0 {
        return;
    }
    if node.is_null() {
        log(&format!("attach {surface_id}: node is null"));
        return;
    }
    // SurfaceHolder 与 OH_NativeXComponent 两条接入路径互斥，本框架用 holder 管生命周期，
    // 只能从节点建 provider。
    let provider = unsafe { OH_ArkUI_AccessibilityProvider_Create(node) };
    if provider.is_null() {
        log(&format!("attach {surface_id}: provider unavailable"));
        return;
    }
    let Ok(instance) = CString::new(surface_id) else {
        log(&format!("attach {surface_id}: id holds a NUL"));
        return;
    };
    let mut callbacks = callbacks_table();
    let registered = unsafe {
        OH_ArkUI_AccessibilityProviderRegisterCallbackWithInstance(
            instance.as_ptr(),
            provider,
            &mut callbacks,
        )
    };
    log(&format!(
        "attach {surface_id}: provider={:p} register code={registered}",
        provider
    ));
    if registered != 0 {
        unsafe { OH_ArkUI_AccessibilityProvider_Dispose(provider) };
        return;
    }
    let mut guard = lock_surface(&state);
    guard.provider = provider as usize;
}

pub fn detach(surface_id: &str) {
    let state = surfaces().remove(surface_id);
    let Some(state) = state else {
        log(&format!("detach {surface_id}: no surface"));
        return;
    };
    let provider = {
        let mut guard = lock_surface(&state);
        let provider = guard.provider;
        guard.provider = 0;
        provider
    };
    if provider != 0 {
        unsafe {
            OH_ArkUI_AccessibilityProvider_Dispose(provider as *mut ArkUI_AccessibilityProvider)
        };
    }
    log(&format!("detach {surface_id}"));
}

pub fn set_callbacks(surface_id: &str, callbacks: A11yCallbacks) {
    let state = surface(surface_id);
    let needs_activation = {
        let mut guard = lock_surface(&state);
        guard.callbacks = Some(Arc::new(Mutex::new(callbacks)));
        guard.active && guard.snapshot.is_none()
    };
    if needs_activation {
        activate(&state);
    }
}

pub fn tree_update(surface_id: &str, tree_update: TreeUpdate) {
    let state = surface(surface_id);
    let events = {
        let mut guard = lock_surface(&state);
        if !guard.active {
            return;
        }
        apply_update(&mut guard, tree_update)
    };
    send_events(&state, events);
}

pub fn set_enabled(enabled: bool) {
    let states = all_surfaces();
    log(&format!("set_enabled {enabled} surfaces={}", states.len()));
    for state in states {
        if enabled {
            let has_snapshot = lock_surface(&state).snapshot.is_some();
            if !has_snapshot {
                activate(&state);
            }
        } else {
            deactivate(&state);
        }
    }
}
