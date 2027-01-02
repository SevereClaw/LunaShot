//! Одиночная клавиша снимка через перехват клавиатуры.
//!
//! Обычную горячую клавишу Windows игры умеют отключать, а другая программа — занять раньше нас.
//! Перехват видит нажатие до них. Окна, запущенные от администратора, он не видит:
//! там срабатывает обычная горячая клавиша, поэтому нужны обе.
use global_hotkey::hotkey::{Code, HotKey};
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL},
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Код клавиши, которую ждём; 0 — никакую.
static KEY: AtomicU32 = AtomicU32::new(0);
/// Не выпускать из снимка: ни «Пуск» по Win, ни переключение окон по Alt+Tab.
static LOCKED: AtomicBool = AtomicBool::new(false);
/// Когда нажали клавишу снимка, если программа до него ещё не дошла; 0 — не ждём.
/// Экран снимается не мгновенно, и Win, нажатая в это время, тоже открыла бы «Пуск».
static ASKED: AtomicU32 = AtomicU32::new(0);
/// Дольше снимка не ждём: программа занята другим, и клавишу Win пора вернуть.
const ASKED_FOR: u32 = 3000;
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Повторы при удержании идут чаще. Пауза дольше — отпускание прошло мимо нас.
const REPEAT_GAP: u32 = 1100;

struct State {
    press: Press,
    /// Клавиши, которыми уходят к другим окнам: см. `LEAVING`.
    leaving: [Press; 4],
    shoot: Box<dyn Fn()>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Ставит перехват. Поток отдельный: пока программа рисует кадр, клавиатура ждать не должна.
pub fn start(shoot: impl Fn() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || unsafe {
        STATE.set(Some(State { press: Press::default(), leaving: Default::default(), shoot: Box::new(shoot) }));
        // Если ответ запаздывает (игра заняла весь процессор), Windows отключает перехват.
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), GetModuleHandleW(std::ptr::null()), 0);
        let _ = tx.send(!hook.is_null());
        let mut msg = std::mem::zeroed();
        while !hook.is_null() && GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
    });
    INSTALLED.store(rx.recv().unwrap_or(false), Relaxed);
}

/// Ждать эту клавишу. `false` — перехват для неё не годится: сочетаниям хватает обычной
/// горячей клавиши, а проглоченная буква после Win открывала бы «Пуск».
pub fn arm(key: &HotKey) -> bool {
    let vk = if key.mods.is_empty() { virtual_key(key.key) } else { None };
    KEY.store(vk.unwrap_or(0) as u32, Relaxed);
    vk.is_some() && INSTALLED.load(Relaxed)
}

pub fn disarm() {
    KEY.store(0, Relaxed);
}

pub fn lock(on: bool) {
    let before = LOCKED.swap(on, Relaxed);
    ASKED.store(0, Relaxed);
    if on && !before {
        spoil_held_win();
    }
}

/// Win зажали ещё до снимка — её отпускание открыло бы «Пуск». Windows не делает этого,
/// если между нажатием и отпусканием была другая клавиша: посылаем ту, что ничего не значит.
fn spoil_held_win() {
    const NOTHING: VIRTUAL_KEY = 0xE8;
    if [VK_LWIN, VK_RWIN].iter().all(|k| unsafe { GetAsyncKeyState(*k as i32) } >= 0) {
        return;
    }
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: NOTHING, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let keys = [key(0), key(KEYEVENTF_KEYUP)];
    unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) };
}

const LEAVING: [VIRTUAL_KEY; 4] = [VK_LWIN, VK_RWIN, VK_TAB, VK_ESCAPE];

/// Уведёт ли клавиша к другому окну. Сами по себе Tab и Esc нужны выбору области,
/// а Ctrl+Shift+Esc остаётся: диспетчер задач должен открываться всегда.
fn leaves(key: VIRTUAL_KEY, alt: bool, ctrl: bool, shift: bool) -> bool {
    match key {
        VK_TAB => alt,
        VK_ESCAPE => alt || ctrl && !shift,
        _ => true,
    }
}

/// Снимок идёт или вот-вот начнётся.
fn locked(taking: bool, asked: u32, time: u32) -> bool {
    taking || asked != 0 && time.wrapping_sub(asked) < ASKED_FOR
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lparam as *const KBDLLHOOKSTRUCT);
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let verdict = STATE.with_borrow_mut(|s| {
            let s = s.as_mut()?;
            if let Some(i) = LEAVING.iter().position(|w| *w as u32 == k.vkCode) {
                let held = |key: u16| unsafe { GetAsyncKeyState(key as i32) } < 0;
                let leaves = leaves(LEAVING[i], k.flags & LLKHF_ALTDOWN != 0, held(VK_CONTROL), held(VK_SHIFT));
                let block = leaves && locked(LOCKED.load(Relaxed), ASKED.load(Relaxed), k.time);
                let v = s.leaving[i].guard(block, k.vkCode, down, k.time);
                if v != Verdict::Pass {
                    return Some(v);
                }
            }
            let v = s.press.step(KEY.load(Relaxed), k.vkCode, down, k.time, no_modifiers);
            if v == Verdict::Shoot {
                ASKED.store(k.time.max(1), Relaxed); // до события: иначе отметка пережила бы снимок
                (s.shoot)();
            }
            Some(v)
        });
        if verdict.is_some_and(|v| v != Verdict::Pass) {
            return 1; // дальше нажатие не идёт
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

fn no_modifiers() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].iter().all(|k| unsafe { GetAsyncKeyState(*k as i32) } >= 0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    Pass,
    Swallow,
    Shoot,
}

/// Наша клавиша, пока она зажата.
#[derive(Default)]
struct Press {
    held: u32,
    last: u32,
}

impl Press {
    fn step(&mut self, key: u32, vk: u32, down: bool, time: u32, alone: impl Fn() -> bool) -> Verdict {
        let ours = self.held != 0 && vk == self.held;
        if ours && !down {
            self.held = 0;
            return Verdict::Swallow;
        }
        if ours && time.wrapping_sub(self.last) < REPEAT_GAP {
            self.last = time;
            return Verdict::Swallow;
        }
        if ours {
            self.held = 0;
        }
        if down && key != 0 && vk == key && alone() {
            *self = Press { held: vk, last: time };
            return Verdict::Shoot;
        }
        Verdict::Pass
    }

    /// Проглоченное нажатие глотается до отпускания, даже если снимок уже закончен,
    /// а отпускание нажатой раньше проходит: иначе Windows считала бы её зажатой.
    fn guard(&mut self, block: bool, vk: u32, down: bool, time: u32) -> Verdict {
        match self.step(if block { vk } else { 0 }, vk, down, time, || true) {
            Verdict::Shoot => Verdict::Swallow,
            v => v,
        }
    }
}

/// Те же коды, что занимает `global-hotkey`: обе дороги должны слушать одну клавишу.
fn virtual_key(code: Code) -> Option<VIRTUAL_KEY> {
    let name = code.to_string();
    let after = |prefix: &str| name.strip_prefix(prefix);
    if let Some([c]) = after("Key").or(after("Digit")).map(str::as_bytes) {
        return Some(*c as VIRTUAL_KEY);
    }
    if let Some(n) = after("F").and_then(|n| n.parse::<VIRTUAL_KEY>().ok()) {
        return (1..=24).contains(&n).then(|| VK_F1 + n - 1);
    }
    if let Some(n) = after("Numpad").and_then(|n| n.parse::<VIRTUAL_KEY>().ok()) {
        return Some(VK_NUMPAD0 + n);
    }
    Some(match code {
        Code::PrintScreen => VK_SNAPSHOT,
        Code::Pause => VK_PAUSE,
        Code::ScrollLock => VK_SCROLL,
        Code::Insert => VK_INSERT,
        Code::Delete => VK_DELETE,
        Code::Home => VK_HOME,
        Code::End => VK_END,
        Code::PageUp => VK_PRIOR,
        Code::PageDown => VK_NEXT,
        Code::ArrowLeft => VK_LEFT,
        Code::ArrowUp => VK_UP,
        Code::ArrowRight => VK_RIGHT,
        Code::ArrowDown => VK_DOWN,
        Code::Backquote => VK_OEM_3,
        Code::Minus => VK_OEM_MINUS,
        Code::Equal => VK_OEM_PLUS,
        Code::BracketLeft => VK_OEM_4,
        Code::BracketRight => VK_OEM_6,
        Code::Backslash => VK_OEM_5,
        Code::Semicolon => VK_OEM_1,
        Code::Quote => VK_OEM_7,
        Code::Comma => VK_OEM_COMMA,
        Code::Period => VK_OEM_PERIOD,
        Code::Slash => VK_OEM_2,
        Code::IntlBackslash => VK_OEM_102,
        Code::Space => VK_SPACE,
        Code::Tab => VK_TAB,
        Code::CapsLock => VK_CAPITAL,
        Code::Backspace => VK_BACK,
        Code::Enter | Code::NumpadEnter => VK_RETURN,
        Code::ContextMenu => VK_APPS,
        Code::NumLock => VK_NUMLOCK,
        Code::NumpadAdd => VK_ADD,
        Code::NumpadSubtract => VK_SUBTRACT,
        Code::NumpadMultiply => VK_MULTIPLY,
        Code::NumpadDivide => VK_DIVIDE,
        Code::NumpadDecimal => VK_DECIMAL,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::*;

    const A: u32 = 65;
    const B: u32 = 66;

    #[test]
    fn one_press_is_one_shot() {
        let mut p = Press::default();
        let yes = || true;
        assert_eq!(p.step(A, B, true, 0, yes), Pass);
        assert_eq!(p.step(A, A, true, 10, yes), Shoot);
        assert_eq!(p.step(A, A, true, 510, yes), Swallow, "удержание");
        assert_eq!(p.step(A, B, true, 520, yes), Pass);
        assert_eq!(p.step(0, A, false, 530, yes), Swallow, "клавишу сменили, пока она зажата");
        assert_eq!(p.step(A, A, true, 540, yes), Shoot);
        assert_eq!(p.step(A, A, true, 5000, yes), Shoot, "отпускание прошло мимо");
        assert_eq!(p.step(A, A, false, 5010, yes), Swallow);
        assert_eq!(p.step(A, A, false, 5020, yes), Pass);
    }

    #[test]
    fn combinations_and_other_keys_pass() {
        let mut p = Press::default();
        assert_eq!(p.step(A, A, true, 0, || false), Pass, "Ctrl+A остаётся программе");
        assert_eq!(p.step(A, A, false, 10, || true), Pass);
        assert_eq!(p.step(0, A, true, 20, || true), Pass);
        assert_eq!(p.step(0, 0, false, 30, || true), Pass);
    }

    #[test]
    fn win_is_blocked_only_during_a_shot() {
        let win = VK_LWIN as u32;
        let mut p = Press::default();
        assert_eq!(p.guard(false, win, true, 0), Pass);
        assert_eq!(p.guard(true, win, false, 10), Pass, "нажали до снимка");
        assert_eq!(p.guard(true, win, true, 20), Swallow);
        assert_eq!(p.guard(false, win, true, 300), Swallow, "снимок закончен, клавиша ещё зажата");
        assert_eq!(p.guard(false, win, false, 310), Swallow);
        assert_eq!(p.guard(false, win, true, 320), Pass);
    }

    #[test]
    fn win_is_blocked_before_the_shot_starts() {
        assert!(!locked(false, 0, 100));
        assert!(locked(true, 0, 100));
        assert!(locked(false, 100, 100), "обе клавиши нажали разом");
        assert!(locked(false, u32::MAX - 10, 50), "счётчик времени начался заново");
        assert!(!locked(false, 100, 100 + ASKED_FOR), "снимок так и не начался");
    }

    #[test]
    fn only_switching_windows_is_blocked() {
        let plain = |key| leaves(key, false, false, false);
        assert!(plain(VK_LWIN) && plain(VK_RWIN));
        assert!(!plain(VK_TAB) && !plain(VK_ESCAPE), "другое окно и отмена");
        assert!(leaves(VK_TAB, true, false, false), "Alt+Tab");
        assert!(leaves(VK_TAB, true, false, true), "Alt+Shift+Tab");
        assert!(leaves(VK_ESCAPE, true, false, false), "Alt+Esc");
        assert!(leaves(VK_ESCAPE, false, true, false), "Ctrl+Esc");
        assert!(!leaves(VK_ESCAPE, false, true, true), "диспетчер задач");
    }

    #[test]
    fn keys_have_codes() {
        for (code, vk) in [
            (Code::KeyA, 0x41), (Code::Digit4, 0x34), (Code::F1, 0x70), (Code::F24, 0x87),
            (Code::Numpad0, 0x60), (Code::Numpad9, 0x69), (Code::PrintScreen, 0x2C), (Code::Backquote, 0xC0),
        ] {
            assert_eq!(virtual_key(code), Some(vk), "{code:?}");
        }
        assert_eq!(virtual_key(Code::Fn), None);
    }
}
