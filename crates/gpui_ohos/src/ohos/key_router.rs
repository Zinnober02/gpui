//! 物理按键通道。
//!
//! ArkUI 把一个按键分发三次，任一环消费就跳过后续：先给应用（`onKeyPreIme`），再给
//! 输入法，最后再给应用（`onKeyEvent`）。
//!
//! 第一次分发必须在输入法看到按键之前定下归属，原因是输入法会静默吞键：非组字状态下
//! 数字键的按下与抬起都被取走，既不回调文本也不留第三次分发的事件；回车、退格、删除、
//! Escape 只有输入法回调这一条回头路，而窗口没有文本输入处理器时那条路直接丢弃。
//!
//! 归属由 `ownership` 判定：命令键直接归应用，文本键按处理器的 `prefers_ime` 决定，
//! 其余交给输入法。组字与否由输入法的真实回调推断，因为平台没有查询接口。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

use super::{input_queue, vk};

/// 修饰键的状态位。
const CONTROL: u8 = 1 << 0;
const ALT: u8 = 1 << 1;
const SHIFT: u8 = 1 << 2;
const PLATFORM: u8 = 1 << 3;

/// 键盘修饰键的状态。
///
/// 按键事件到达的是 ArkUI 线程，窗口在平台线程上分派，所以这里是进程级共享的状态。
static MODIFIERS: AtomicU8 = AtomicU8::new(0);

/// 大小写锁定状态。按键事件逐个报上来，窗口在平台线程上读。
static CAPSLOCK: AtomicBool = AtomicBool::new(false);

/// 被应用截走的键码。
///
/// 按下归了应用，它的抬起也必须归应用，否则输入法会收到半个它从没见过的按键周期，而
/// 应用那边的按键状态会停在按住。
#[derive(Default)]
struct Captured {
    keys: HashSet<i32>,
}

impl Captured {
    /// 这一拍是否由应用消费。
    fn takes(&mut self, code: i32, down: bool, owner: Ownership) -> bool {
        if self.keys.contains(&code) {
            if !down {
                self.keys.remove(&code);
            }
            return true;
        }
        if down && owner == Ownership::App {
            self.keys.insert(code);
            return true;
        }
        false
    }

    fn clear(&mut self) {
        self.keys.clear();
    }
}

thread_local! {
    static CAPTURED: RefCell<Captured> = RefCell::new(Captured::default());
    /// 已经交给 GPUI 的按下，用来判断一次抬起该不该转发。
    static DELIVERED: RefCell<HashSet<i32>> = RefCell::new(HashSet::new());
}

/// 当前的修饰键状态。
pub(crate) fn modifiers() -> crate::Modifiers {
    let bits = MODIFIERS.load(Ordering::SeqCst);
    crate::Modifiers {
        control: bits & CONTROL != 0,
        alt: bits & ALT != 0,
        shift: bits & SHIFT != 0,
        platform: bits & PLATFORM != 0,
        // 这个平台没有把功能键当成修饰键上报。
        function: false,
    }
}

/// 最近一次随按键事件报上来的大小写锁定状态。
pub(crate) fn capslock() -> crate::Capslock {
    crate::Capslock {
        on: CAPSLOCK.load(Ordering::SeqCst),
    }
}

fn note_capslock(on: bool) {
    CAPSLOCK.store(on, Ordering::SeqCst);
}

/// 丢掉累积的修饰键状态。
///
/// 焦点离开之后，按下的修饰键不会再有抬起事件送达，状态卡在按下会让此后的输入全部被
/// 当成快捷键。
pub(crate) fn forget() {
    CAPTURED.with(|captured| captured.borrow_mut().clear());
    DELIVERED.with(|delivered| delivered.borrow_mut().clear());
    if MODIFIERS.swap(0, Ordering::SeqCst) != 0 {
        vk::log("[gpui_ohos] modifiers reset after focus loss");
    }
}

fn is_modifier_key(code: i32) -> bool {
    matches!(code, 2072 | 2073 | 2047 | 2048 | 2045 | 2046 | 2076 | 2077)
}

fn update_modifiers(code: i32, down: bool) -> crate::Modifiers {
    let bit = match code {
        2072 | 2073 => CONTROL,
        2047 | 2048 => SHIFT,
        2045 | 2046 => ALT,
        2076 | 2077 => PLATFORM,
        _ => return modifiers(),
    };
    if down {
        MODIFIERS.fetch_or(bit, Ordering::SeqCst);
    } else {
        MODIFIERS.fetch_and(!bit, Ordering::SeqCst);
    }
    modifiers()
}

/// 一个键的归属。任何一个键都必须落在这三种之一，不存在没人拥有的键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ownership {
    /// 修饰键：只更新状态，事件本身继续交给系统。
    Modifier,
    /// 系统输入法。
    Ime,
    /// 应用接管，作为按键事件派发。
    App,
}

/// 一个窗口的文本输入状态，取自处理器自己的两个查询。
///
/// 按键的归属在 ArkUI 线程上判定，处理器在平台线程上装与卸，所以这份登记是进程级的。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextInputState {
    /// 可打印键该不该先给输入法。
    ///
    /// 编辑器按自己是否要字符输入回答：Vim 插入模式要，普通模式下字母必须走按键绑定。
    /// 终端的处理器用上游默认值 `false`，原始按键直接到达终端进程。
    pub(crate) prefers_ime: bool,
    /// 这个处理器收文本，也就是它插入字符。终端就靠这条收到字母与标点。
    pub(crate) accepts_text: bool,
}

static TEXT_INPUT: LazyLock<Mutex<HashMap<String, TextInputState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn text_input() -> std::sync::MutexGuard<'static, HashMap<String, TextInputState>> {
    TEXT_INPUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 这个窗口的文本输入状态。从没登记过的窗口两项都是 `false`：它没有处理器可问，自己的
/// 文本键自己收下。
pub(crate) fn text_input_state(window_id: &str) -> TextInputState {
    text_input().get(window_id).copied().unwrap_or_default()
}

/// 这个窗口有处理器要问。已有的状态留到下一次刷新，装上处理器的这一拍不把它清掉。
pub(crate) fn note_text_input_window(window_id: &str) {
    text_input().entry(window_id.to_string()).or_default();
}

/// 平台线程问过处理器之后的结论。
pub(crate) fn set_text_input_state(window_id: &str, state: TextInputState) {
    text_input().insert(window_id.to_string(), state);
}

/// 窗口不再有文本输入处理器，或者它已经不在了。
pub(crate) fn forget_text_input(window_id: &str) {
    text_input().remove(window_id);
}

/// 等下一次刷新的窗口 id。
pub(crate) fn text_input_windows() -> Vec<String> {
    text_input().keys().cloned().collect()
}

/// 系统的输入法切换。
///
/// 这一组归系统，应用两条路都不走，也不等输入法的答复：它不是输入法要组字的键。
fn is_ime_switch(modifiers: crate::Modifiers, code: i32) -> bool {
    modifiers.control && is_space(code)
}

/// 这个键归谁。
///
/// 判定只看这一拍的四个事实，不碰队列也不改状态，所以它是可以逐条断言的。
pub(crate) fn ownership(
    state: TextInputState,
    composing: bool,
    modifiers: crate::Modifiers,
    code: i32,
) -> Ownership {
    if is_modifier_key(code) {
        return Ownership::Modifier;
    }
    if is_ime_switch(modifiers, code) {
        return Ownership::Ime;
    }
    // 组字中的一切归输入法：候选词的选择、取消、翻页都在它那里。
    if composing {
        return Ownership::Ime;
    }
    if modifiers.control || modifiers.alt || modifiers.platform {
        return Ownership::App;
    }
    // 命令键不带字符，输入法对它们只会回调编辑动作；窗口没有处理器时那条路是断的，
    // 所以非组字时一律由应用接管。
    if is_command_key(code) {
        return Ownership::App;
    }
    // 数字与小键盘符号在非组字时归应用：输入法会把按下与抬起都取走且不回调任何东西。
    if is_decimal_digit(code) || is_numpad_symbol(code) {
        return Ownership::App;
    }
    if is_text_key(code) {
        // 只有处理器说要字符输入时才交给输入法：编辑器在 Vim 普通模式回答不收，那里
        // 字母必须走按键绑定；终端的默认回答也是不收。归了应用的那一侧，字符靠补投
        // 交回处理器。
        return if state.prefers_ime {
            Ownership::Ime
        } else {
            Ownership::App
        };
    }
    // 白名单之外：保持今天的去向，交给输入法。截走音量、返回、主页这类键会破坏系统
    // 行为，所以没有明确拥有的键码绝不截走。
    Ownership::Ime
}

/// 第一次分发。返回值表示这次事件是否被应用截走。
pub(crate) fn pre_ime(
    window_id: &str,
    action: i32,
    code: i32,
    unicode: i32,
    generation: u64,
    capslock: bool,
) -> bool {
    let down = action == 0;
    note_capslock(capslock);
    let modifiers = update_modifiers(code, down);
    let composing = super::inputmethod::is_composing();
    let state = text_input_state(window_id);
    let owner = ownership(state, composing, modifiers, code);
    // 取消组字的键在组字中仍然放给输入法。推断要在这里清掉：它取消之后不会交回文本，
    // 欠着的那次答复永远不会来。
    if down && composing && is_cancel_key(code) {
        note_ime_responded();
    }
    if owner == Ownership::Modifier {
        input_queue::submit(
            generation,
            input_queue::Input::Modifiers {
                window_id: window_id.to_string(),
            },
        );
        return false;
    }
    let captured = CAPTURED.with(|captured| captured.borrow_mut().takes(code, down, owner));
    if !captured {
        if down
            && owner == Ownership::Ime
            && !is_ime_switch(modifiers, code)
            && is_composable_key(code)
        {
            // 放给输入法了。它要么交回文本，要么把这次按键留在自己那里继续组字；
            // 两种结果下面的提交回调都会告诉我们。
            note_passed_to_ime(code);
        }
        return false;
    }
    let typed = typed_character(unicode);
    let text_fallback = text_fallback(state, modifiers, typed, code);
    input_queue::submit(
        generation,
        input_queue::Input::Key {
            window_id: window_id.to_string(),
            down,
            code,
            modifiers,
            text_fallback,
            typed,
        },
    );
    true
}

fn is_space(code: i32) -> bool {
    code == 2050
}

/// 事件自己带来的字符。
///
/// 表里存的是按键在无修饰状态下的字符，Shift 会把数字变成括号一类的符号，所以有
/// 事件的字符时以它为准。
fn typed_character(unicode: i32) -> Option<char> {
    u32::try_from(unicode)
        .ok()
        .filter(|value| *value > 0)
        .and_then(char::from_u32)
        .filter(|character| !character.is_control())
}

/// 输入法收走、还没交回文本的那个键。零表示没有。
///
/// 组字状态没有查询接口：预上屏那条路要输入法调用 `SetPreviewText`，而这条输入法直接
/// 提交，从不调用。能观测到的只有按键的去向：收了键却还没给出文本，说明它正在组字。
static EXPECTING: AtomicI32 = AtomicI32::new(0);

/// 记下这个键交给了输入法，等它的答复。
fn note_passed_to_ime(code: i32) {
    EXPECTING.store(code, Ordering::SeqCst);
}

/// 输入法给出了答复：交回文本，或者执行了编辑动作。
pub(crate) fn note_ime_responded() {
    EXPECTING.store(0, Ordering::SeqCst);
}

/// 输入法是否欠着一个键的答复，也就是正在组字。
pub(crate) fn is_composing() -> bool {
    EXPECTING.load(Ordering::SeqCst) != 0
}

/// 会走到输入法那里产生文字或组字的键。
fn is_composable_key(code: i32) -> bool {
    (2017..=2042).contains(&code) || code == 2050
}

/// 取消组字的键。
///
/// Escape 一定会取消组字：不清掉推断的话欠着的答复永远没人还，之后每个键都会被当成
/// 组字中交给输入法，应用看起来就卡住了。
fn is_cancel_key(code: i32) -> bool {
    matches!(code, 2070 | 2071)
}

/// 十进制数字键，主键盘与小键盘都算。
fn is_decimal_digit(code: i32) -> bool {
    (2000..=2009).contains(&code) || (2103..=2112).contains(&code)
}

/// 小键盘的运算符、点、逗号、等号与括号。
///
/// 它们与数字同属小键盘，输入法对它们同样会静默吞掉按下与抬起，所以按数字那一类归应用。
/// 这是从数字的行为推断出来的，设备上的按键日志还没覆盖到这几个键码。
fn is_numpad_symbol(code: i32) -> bool {
    (2113..=2118).contains(&code) || (2120..=2122).contains(&code)
}

/// 打出字符的文本键：字母、空格与标点。
fn is_text_key(code: i32) -> bool {
    (2017..=2042).contains(&code) || code == 2050 || matches!(code, 2043 | 2044 | 2056..=2066)
}

/// 会打出字符的键码，数字与小键盘符号也算：它们的字符由映射表提供。
fn types_character(code: i32) -> bool {
    is_text_key(code) || is_decimal_digit(code) || is_numpad_symbol(code)
}

/// 应用接管一个键之后，要不要把它打出的字符补投给处理器。
///
/// 补投走的是文本输入那条路，只对收文本的处理器有意义：终端靠它收到字母与标点，
/// 按键表里没有那些条目。编辑器在不要字符输入时回答不收（Vim 普通模式），没有绑定
/// 的字母于是不会被当成文本插进正文。带 Ctrl/Alt/Meta 的组合一律不补投，那是快捷键。
pub(crate) fn text_fallback(
    state: TextInputState,
    modifiers: crate::Modifiers,
    typed: Option<char>,
    code: i32,
) -> bool {
    state.accepts_text
        && !modifiers.control
        && !modifiers.alt
        && !modifiers.platform
        && (typed.is_some() || types_character(code))
}

/// 不带字符的命令键。它们在任何窗口里都由应用接管。
fn is_command_key(code: i32) -> bool {
    matches!(
        code,
        2012..=2015      // 方向键
            | 2049       // Tab
            | 2054 | 2119 // 回车与小键盘回车
            | 2055       // Backspace
            | 2068 | 2069 // PageUp / PageDown
            | 2070 | 2071 // Escape / Forward-Delete
            | 2081..=2083 // Home / End / Insert
            | 2090..=2101 // F1..F12
    )
}

/// 第三次分发。收到的键直接交给 GPUI。
///
/// 不判断它是命令键还是字符键，也不判断输入法是否在组字：组字中的键根本不会到这儿。
/// 孤立的抬起丢掉，它可能来自一次按下被输入法取走的按键。
pub(crate) fn post_ime(window_id: &str, action: i32, code: i32, generation: u64, capslock: bool) {
    let down = action == 0;
    note_capslock(capslock);
    let modifiers = update_modifiers(code, down);
    if down {
        DELIVERED.with(|delivered| delivered.borrow_mut().insert(code));
    } else {
        let paired = DELIVERED.with(|delivered| delivered.borrow_mut().remove(&code));
        if !paired {
            vk::log(&format!(
                "[gpui_ohos] orphan key release for code={code}, dropped"
            ));
            return;
        }
    }
    input_queue::submit(
        generation,
        input_queue::Input::Key {
            window_id: window_id.to_string(),
            down,
            code,
            modifiers,
            // 输入法没有消费这个键，说明它不打算为此交回文本。会话不在时这是唯一的文本
            // 来源；会话在时留给 InputText，否则字母会被插两次。要不要补投同样由处理器
            // 收不收文本决定。
            text_fallback: !super::inputmethod::is_attached()
                && text_input_state(window_id).accepts_text,
            typed: None,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Modifiers;

    fn state(prefers_ime: bool, accepts_text: bool) -> TextInputState {
        TextInputState {
            prefers_ime,
            accepts_text,
        }
    }

    /// 每一种窗口状态：没有处理器、编辑器要字符输入、编辑器不要字符输入、只收文本却
    /// 不交给输入法。
    fn every_state() -> [TextInputState; 4] {
        [
            state(false, false),
            state(true, true),
            state(false, true),
            state(true, false),
        ]
    }

    /// 修饰键的键码。判错会让它们走进按键分派，编辑器于是收到一个没有字符的 Ctrl。
    #[test]
    fn modifier_keys_are_recognised() {
        for code in [2072, 2073, 2047, 2048, 2045, 2046, 2076, 2077] {
            assert!(is_modifier_key(code), "modifier {code}");
        }
        assert!(!is_modifier_key(2017), "a letter is not a modifier");
        assert!(!is_modifier_key(2012), "an arrow is not a modifier");
    }

    /// 数字的范围。多算会连小键盘的运算符一起接管，少算会让那些数字消失。
    #[test]
    fn decimal_digits_exclude_numpad_operators() {
        for code in 2000..=2009 {
            assert!(is_decimal_digit(code), "main row {code}");
        }
        for code in 2103..=2112 {
            assert!(is_decimal_digit(code), "numpad {code}");
        }
        for code in [2113, 2114, 2115, 2116] {
            assert!(!is_decimal_digit(code), "numpad operator {code}");
        }
        assert!(!is_decimal_digit(2017), "a letter is not a digit");
    }

    /// 组字状态跟着输入法的答复走。收了键不答复就是组字中，答复了就退出。
    #[test]
    fn composition_follows_the_answer() {
        note_ime_responded();
        assert!(!is_composing());
        note_passed_to_ime(2017);
        assert!(
            is_composing(),
            "a key held by the input method means composing"
        );
        note_ime_responded();
        assert!(!is_composing(), "an answer ends the composition");
    }

    /// 会进入组字的键。数字不在其中：它们在非组字时归应用。
    #[test]
    fn composable_keys_cover_letters_and_space() {
        assert!(is_composable_key(2017), "a");
        assert!(is_composable_key(2042), "z");
        assert!(is_composable_key(2050), "space");
        assert!(!is_composable_key(2000), "digit zero");
        assert!(!is_composable_key(2054), "enter");
    }

    /// 命令键在任何窗口里都归应用：输入法那条回调路会把退格换成一次空范围的替换，
    /// 没有处理器时更是直接丢弃。
    #[test]
    fn command_keys_belong_to_the_application() {
        let commands = [
            2012, 2013, 2014, 2015, // 方向键
            2049, // Tab
            2054, 2119, // 回车与小键盘回车
            2055, // Backspace
            2068, 2069, // PageUp / PageDown
            2070, 2071, // Escape / Forward-Delete
            2081, 2082, 2083, // Home / End / Insert
            2090, 2101, // F1 与 F12
        ];
        for code in commands {
            for state in every_state() {
                assert_eq!(
                    ownership(state, false, Modifiers::default(), code),
                    Ownership::App,
                    "command {code} with {state:?}"
                );
            }
        }
    }

    /// 文本键跟着处理器的 `prefers_ime` 走：要字符输入时只有输入法能交回文字，不要时
    /// 字母必须走按键绑定（Vim 普通模式、终端）。收不收文本不影响归属。
    #[test]
    fn text_keys_follow_the_ime_preference() {
        let text_keys = [
            2017, 2020, 2042, // 字母
            2050, // 空格
            2043, 2044, // 逗号与句点
            2056, 2066, // 反引号与加号
        ];
        for code in text_keys {
            for accepts_text in [false, true] {
                assert_eq!(
                    ownership(state(true, accepts_text), false, Modifiers::default(), code),
                    Ownership::Ime,
                    "text key {code} preferring the input method, accepts_text={accepts_text}"
                );
                assert_eq!(
                    ownership(
                        state(false, accepts_text),
                        false,
                        Modifiers::default(),
                        code
                    ),
                    Ownership::App,
                    "text key {code} not preferring the input method, accepts_text={accepts_text}"
                );
            }
        }
    }

    /// 数字与小键盘符号在任何窗口里都归应用：输入法会把它们的按下与抬起都取走且不
    /// 回调任何东西。
    #[test]
    fn digits_and_numpad_symbols_belong_to_the_application() {
        let codes = (2000..=2009)
            .chain(2103..=2112)
            .chain(2113..=2118)
            .chain(2120..=2122);
        for code in codes {
            for state in every_state() {
                assert_eq!(
                    ownership(state, false, Modifiers::default(), code),
                    Ownership::App,
                    "digit or numpad symbol {code} with {state:?}"
                );
            }
        }
    }

    /// 组字中的一切归输入法。取消键在组字中也放给输入法，推断由 `pre_ime` 自己清掉。
    #[test]
    fn composition_gives_every_key_to_the_input_method() {
        for code in [2017, 2000, 2055, 2054, 2012, 2113, 2085, 1, 2070, 2071] {
            for state in every_state() {
                assert_eq!(
                    ownership(state, true, Modifiers::default(), code),
                    Ownership::Ime,
                    "code {code} while composing with {state:?}"
                );
            }
        }
    }

    /// 带 Ctrl/Alt/Meta 的组合归应用。Shift 不算：它只是把字符换成另一个字符。
    #[test]
    fn modified_keys_belong_to_the_application() {
        let modified = [
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Modifiers {
                platform: true,
                ..Default::default()
            },
        ];
        for modifiers in modified {
            for state in every_state() {
                assert_eq!(
                    ownership(state, false, modifiers, 2017),
                    Ownership::App,
                    "a modified letter with {state:?}"
                );
                assert_eq!(
                    ownership(state, false, modifiers, 2055),
                    Ownership::App,
                    "a modified command key with {state:?}"
                );
            }
        }
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            ownership(state(true, true), false, shift, 2017),
            Ownership::Ime,
            "shift only changes the character"
        );
    }

    /// Ctrl+Space 是系统的输入法切换：归系统，应用两条路都不走，也不等输入法的答复。
    #[test]
    fn control_space_stays_with_the_system() {
        let control = Modifiers {
            control: true,
            ..Default::default()
        };
        for state in every_state() {
            assert_eq!(
                ownership(state, false, control, 2050),
                Ownership::Ime,
                "ctrl-space with {state:?}"
            );
        }
        assert!(
            is_ime_switch(control, 2050),
            "ctrl-space switches the input method"
        );
        assert!(
            !is_ime_switch(Modifiers::default(), 2050),
            "a bare space does not"
        );
        assert!(
            !is_ime_switch(control, 2017),
            "ctrl-a is not the input method switch"
        );
    }

    /// 白名单之外的键码保持今天的去向。截走音量、返回、主页这类键会破坏系统行为。
    #[test]
    fn unrecognised_keys_keep_going_to_the_system() {
        for code in [
            1, 2, 16, 17, 18, 23, 2051, 2052, 2053, 2067, 2075, 2078, 2079, 2080, 2084, 2089, 2102,
        ] {
            for state in every_state() {
                assert_eq!(
                    ownership(state, false, Modifiers::default(), code),
                    Ownership::Ime,
                    "unowned code {code} with {state:?}"
                );
            }
        }
    }

    /// 被应用接走的键，它的抬起也必须归应用；抬起之后忘掉，再一个孤立的抬起不归应用。
    #[test]
    fn a_captured_key_pairs_its_release() {
        let mut captured = Captured::default();
        assert!(
            captured.takes(2055, true, Ownership::App),
            "a backspace down is taken"
        );
        assert!(
            captured.takes(2055, false, Ownership::Ime),
            "the release is paired even if the window changed owner meanwhile"
        );
        assert!(
            !captured.takes(2055, false, Ownership::App),
            "a second release is not ours"
        );
        assert!(
            !captured.takes(2017, true, Ownership::Ime),
            "a key given to the input method is not taken"
        );
    }

    /// 按住不放的重复按下不会把配对弄丢。
    #[test]
    fn a_held_key_stays_captured_until_its_release() {
        let mut captured = Captured::default();
        assert!(captured.takes(2000, true, Ownership::App));
        assert!(
            captured.takes(2000, true, Ownership::App),
            "auto-repeat stays ours"
        );
        assert!(captured.takes(2000, false, Ownership::App));
        assert!(!captured.takes(2000, false, Ownership::App));
    }

    /// 取消组字的键。组字中它们仍然放给输入法，取消之后推断由 `pre_ime` 清掉；不组字
    /// 时 Escape 是应用的命令键。
    #[test]
    fn escape_and_forward_delete_cancel_composition() {
        assert!(is_cancel_key(2070), "escape cancels a composition");
        assert!(is_cancel_key(2071), "forward delete cancels a composition");
        assert!(
            !is_cancel_key(2055),
            "backspace deletes a character, it does not cancel"
        );
        for code in [2070, 2071] {
            assert_eq!(
                ownership(state(true, true), true, Modifiers::default(), code),
                Ownership::Ime,
                "cancel key {code} reaches the input method while composing"
            );
            assert_eq!(
                ownership(state(true, true), false, Modifiers::default(), code),
                Ownership::App,
                "cancel key {code} is a command key outside composition"
            );
        }
    }

    /// 命令键不打字符，补投文本那一项对它们永远关闭。
    #[test]
    fn command_keys_do_not_type_characters() {
        for code in [2012, 2049, 2054, 2055, 2070, 2071, 2081, 2090] {
            assert!(!types_character(code), "command {code}");
            assert!(!is_text_key(code), "command {code}");
        }
        for code in [2017, 2050, 2043, 2000, 2113, 2122] {
            assert!(types_character(code), "character {code}");
        }
    }

    /// 补投文本只在处理器收文本时打开。终端靠它收到字母与标点；Vim 普通模式下没有绑定
    /// 的字母不会被当成文本插进正文。
    #[test]
    fn text_fallback_follows_the_handlers_acceptance() {
        assert!(
            text_fallback(state(false, true), Modifiers::default(), Some('a'), 2017),
            "a terminal takes the character of an unbound letter"
        );
        assert!(
            text_fallback(state(false, true), Modifiers::default(), None, 2000),
            "a digit has no typed character but the table supplies one"
        );
        assert!(
            !text_fallback(state(false, false), Modifiers::default(), Some('a'), 2017),
            "a handler that does not take text gets no insertion"
        );
        for modifiers in [
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Modifiers {
                platform: true,
                ..Default::default()
            },
        ] {
            assert!(
                !text_fallback(state(false, true), modifiers, Some('a'), 2017),
                "a shortcut does not insert its character: {modifiers:?}"
            );
        }
        assert!(
            !text_fallback(state(false, true), Modifiers::default(), None, 2055),
            "a backspace types nothing to insert"
        );
        assert!(
            text_fallback(
                state(false, true),
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                None,
                2000
            ),
            "shift only changes which character the digit types"
        );
    }

    /// 窗口的文本输入状态登记。从没登记过的 id 两项都是 `false`。
    #[test]
    fn text_input_registration_follows_the_window() {
        let id = "window-registered-by-this-test";
        assert_eq!(
            text_input_state(id),
            TextInputState::default(),
            "an unknown window owns its keys"
        );
        note_text_input_window(id);
        assert_eq!(
            text_input_state(id),
            TextInputState::default(),
            "a freshly registered window waits for the first refresh"
        );
        set_text_input_state(id, state(true, true));
        assert_eq!(text_input_state(id), state(true, true));
        assert!(
            text_input_windows().contains(&id.to_string()),
            "a registered window is refreshed every frame"
        );
        // 装处理器的那一拍不能把上一次刷新的结论清掉：那会让随后到达的按键按错归属。
        note_text_input_window(id);
        assert_eq!(
            text_input_state(id),
            state(true, true),
            "registering again keeps the last query result"
        );
        forget_text_input(id);
        assert_eq!(
            text_input_state(id),
            TextInputState::default(),
            "a closed window has no state"
        );
        assert!(!text_input_windows().contains(&id.to_string()));
    }
}
