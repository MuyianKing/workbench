//! 语音识别的「边说边打」：把识别文字用 SendInput 打到当前焦点的输入框。
//!
//! 只在识别线程里调用 —— 它跑在后台线程上，但 SendInput 把按键投到**当前前台窗口**，
//! 所以光标在哪个输入框（Workbench 内或别的程序）就打到哪里。字符走
//! KEYEVENTF_UNICODE（wScan 传 UTF-16 code unit），中文 / 标点都能打，不依赖键盘布局。
//!
//! 腾讯的 `voice_text_str` 是句内累积文本，但**中途会修正已出的字**（实测
//! "我先"→"我想当一"、"你好我是穆易安"→定稿"你好，我是穆易安。"），所以打字
//! 不能只做尾部追加——每帧与该句已打文本求公共前缀，分叉处**退格重打**（见
//! [`typing_step`]），中途错字自动纠正，最终输入框与剪贴板一致。

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
};

/// 实时打字的状态：当前句的 index 与该句**已打出的文本**（用于求公共前缀与退格数）。
#[derive(Default, PartialEq, Eq, Debug)]
pub struct TypedState {
    pub index: i64,
    pub typed: String,
}

/// 一帧 result 的打字动作。
#[derive(PartialEq, Eq, Debug, Clone)]
pub enum Typing {
    /// 本帧没有要打的字
    None,
    /// 纯追加：打出这些字符
    Text(String),
    /// 先按 backspaces 次退格删掉已打的分叉部分，再打出 text
    Correct { backspaces: usize, text: String },
}

/// 一帧 result 的打字决策。
///
/// 依据实测（两句带停顿的音频跑真实 WSS 的原始序列，见 docs/modules/asr.md）：
/// `voice_text_str` 是句内累积，但中间态与定稿都会**修正已出的字**（改误识、插标点）。
/// 因此每帧与该句已打文本求公共前缀：一致部分保留，分叉部分退格重打。
/// 换句（index 变化）时已打文本清零，从头打新句，不做退格。
pub fn typing_step(state: &mut TypedState, index: i64, voice_text: &str) -> Typing {
    if index != state.index {
        state.index = index;
        state.typed.clear();
    }
    if voice_text == state.typed {
        return Typing::None;
    }
    let cur: Vec<char> = state.typed.chars().collect();
    let next: Vec<char> = voice_text.chars().collect();
    let common = cur.iter().zip(next.iter()).take_while(|(a, b)| a == b).count();
    let backspaces = cur.len() - common;
    let text: String = next[common..].iter().collect();
    state.typed = voice_text.to_string();
    if backspaces == 0 {
        if text.is_empty() {
            Typing::None
        } else {
            Typing::Text(text)
        }
    } else {
        Typing::Correct { backspaces, text }
    }
}

/// 把文本逐字符打到当前焦点输入框。每个字符发一对 keydown/keyup（Unicode 注入）。
pub fn type_text(text: &str) {
    if text.is_empty() {
        return;
    }
    for unit in text.encode_utf16() {
        send_key(0, KEYEVENTF_UNICODE, unit);
        send_key(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, unit);
    }
}

/// 按 n 次退格（VK_BACK）：修正已打出去的分叉字符用。
pub fn type_backspaces(n: usize) {
    for _ in 0..n {
        send_key(0x08, 0, 0);
        send_key(0x08, KEYEVENTF_KEYUP, 0);
    }
}

fn send_key(vk: u16, flags: u32, scan: u16) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                // 语音识别打字是本应用生成的输入，带与远程注入相同的标记，
                // 隐私屏拦截本机物理键鼠时不吞这些字（见 privacy_input.rs）
                dwExtraInfo: ppdesk_input::REMOTE_INPUT_TAG,
            },
        },
    };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// 一帧 PCM（16bit LE）的响度：RMS 归一化到 0~1000，**0.1 精度**（分母 32768）。
/// 不能四舍五入成 0~100 整数——低增益麦克风说话的 RMS 只有 0.5~1.5，
/// 整数化会被舍成 0~1，前端波形就没有可用振幅（真机踩过：识别照常出字、
/// 动画层拿到的响度恒 0）。
pub fn rms_level(pcm: &[u8]) -> u32 {
    let n = pcm.len() / 2;
    if n == 0 {
        return 0;
    }
    let sum: f64 = pcm
        .as_chunks::<2>().0.iter()
        .map(|c| {
            let s = i16::from_le_bytes([c[0], c[1]]) as f64;
            s * s
        })
        .sum();
    let rms = (sum / n as f64).sqrt();
    ((rms / 32768.0) * 1000.0).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用两句带停顿音频跑真实 WSS 得到的**原始序列**（见 docs/modules/asr.md 的实测记录）。
    /// (index, voice_text_str)——slice_type 不参与打字决策（定稿与中间态同一套退格修正逻辑）。
    const REAL_SEQUENCE: &[(i64, &str)] = &[
        (0, "你好"),
        (0, "你好"),
        (0, "你好我是木"),
        (0, "你好我是穆易安"),
        (0, "你好，我是穆易安。"),
        (1, "我先"),
        (1, "我先"),
        (1, "我想当一"),
        (1, "我想当一名宇"),
        (1, "我想当一名宇航员"),
        (1, "我想当一名宇航员。"),
    ];

    /// 把一串动作施加到模拟输入框上（退格 = 删尾字符）。
    fn apply(buffer: &mut String, step: Typing) {
        match step {
            Typing::None => {}
            Typing::Text(t) => buffer.push_str(&t),
            Typing::Correct { backspaces, text } => {
                let keep = buffer.chars().count() - backspaces;
                *buffer = buffer.chars().take(keep).collect();
                buffer.push_str(&text);
            }
        }
    }

    #[test]
    fn rms_level_matches_signal_energy() {
        // 全零 = 静音
        assert_eq!(rms_level(&[0u8; 1280]), 0);
        // 满量程方波：RMS = 32767 → 1000（0.1 精度）
        let mut loud = vec![0u8; 1280];
        for c in loud.as_chunks_mut::<2>().0 {
            c.copy_from_slice(&i16::MAX.to_le_bytes());
        }
        assert_eq!(rms_level(&loud), 1000);
        // 半幅正弦采样点：RMS ≈ (amplitude/√2) → ~350
        let mut sine = vec![0u8; 1280];
        for (i, c) in sine.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let s = (16384.0 * (i as f64 / 20.0 * std::f64::consts::TAU).sin()) as i16;
            c.copy_from_slice(&s.to_le_bytes());
        }
        let level = rms_level(&sine);
        assert!((300..=400).contains(&level), "sine rms level = {level}");
        // 奇数字节长度：chunks_exact 自动忽略尾巴，静音样本仍是 0、不崩
        assert_eq!(rms_level(&[0, 0, 7]), 0);
    }

    #[test]
    fn typing_follows_measured_sequence_and_self_corrects() {
        let mut state = TypedState::default();
        let mut buffer = String::new();
        for &(idx, vts) in REAL_SEQUENCE {
            apply(&mut buffer, typing_step(&mut state, idx, vts));
        }
        // 中途的误识（木→穆、先→想）经退格自动纠正，最终与剪贴板一致、无重复
        assert_eq!(buffer, "你好，我是穆易安。我想当一名宇航员。");
    }

    #[test]
    fn typing_final_slice_with_punctuation_corrects_by_backspace() {
        let mut state = TypedState::default();
        assert_eq!(typing_step(&mut state, 0, "你好我是穆易安"), Typing::Text("你好我是穆易安".into()));
        // 定稿插逗号 + 修"木"→"穆"：退格 5 个（"我是木易安"），重打"，我是穆易安。"
        assert_eq!(
            typing_step(&mut state, 0, "你好，我是穆易安。"),
            Typing::Correct { backspaces: 5, text: "，我是穆易安。".into() }
        );
        // 内容没变时不再打
        assert_eq!(typing_step(&mut state, 0, "你好，我是穆易安。"), Typing::None);
        // 换句从头打
        assert_eq!(typing_step(&mut state, 1, "我先"), Typing::Text("我先".into()));
        assert_eq!(state, TypedState { index: 1, typed: "我先".into() });
    }
}
