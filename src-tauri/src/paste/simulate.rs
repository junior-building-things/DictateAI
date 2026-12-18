use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use tauri::{Manager, Runtime};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::error::{AppError, AppResult};

/// Pacing between Backspace keyDown and keyUp events when removing a
/// placeholder. 1 ms (500 keys/sec) causes Chromium/Electron apps to
/// occasionally drop a Backspace and leave a stray leading `"L"` behind.
const BACKSPACE_DELAY_MS: u32 = 4;
const BACKSPACE_RETRY_DELAY_MS: u32 = 6;
const BACKSPACE_SETTLE_MS: u64 = 30;
const BACKSPACE_CONFIRM_MS: u64 = 20;
const MAX_VERIFY_RETRIES: usize = 3;

/// Type `text` into the focused field at enigo's default mac_delay (12 ms).
/// Used for fast-path injection like the 🎙️/✏️ placeholders where
/// reliability isn't a concern (they get overwritten or backspaced moments
/// later anyway).
pub fn insert_text(text: &str) -> AppResult<()> {
    insert_text_with_delay(text, 12)
}

/// Type `text` at a deliberately slow 100 ms/key. Used only for the final
/// rewrite paste — slow enough that apps with their own IME handling
/// (Electron, certain text editors) don't drop characters.
pub fn insert_text_slow(text: &str) -> AppResult<()> {
    insert_text_with_delay(text, 100)
}

/// enigo posts events from the combined session state, so a modifier still
/// physically held (the hotkey chord, typically) merges into every synthetic
/// key: Backspace becomes Cmd+Backspace and deletes a whole line. Wait for the
/// modifiers to come up; if they don't, refuse rather than fire shortcuts.
fn wait_for_modifiers_released() -> AppResult<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
    while modifiers_held() {
        if std::time::Instant::now() >= deadline {
            return Err(AppError::Clipboard(
                "A modifier key is still held, so typing was skipped.".into(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn modifiers_held() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }
    const HID_SYSTEM_STATE: i32 = 1;
    // Shift | Control | Option | Command (Caps Lock deliberately excluded).
    const MODIFIER_MASK: u64 = 0x0002_0000 | 0x0004_0000 | 0x0008_0000 | 0x0010_0000;
    unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) & MODIFIER_MASK != 0 }
}

#[cfg(not(target_os = "macos"))]
fn modifiers_held() -> bool {
    false
}

/// enigo 0.2 posts text in 20-char chunks (the CGEvent unicode-string
/// limit) and, when a chunk starts with a line break, types "\u{200B}\n" —
/// leaving an invisible zero-width space in the document. Pre-split so no
/// piece is longer than 20 chars or starts with a line break; enigo then
/// sends each piece as a single event untouched.
fn unicode_chunks(text: &str) -> Vec<String> {
    const MAX: usize = 20;
    if !text.contains(['\n', '\r']) {
        return vec![text.to_string()];
    }
    let is_break = |c: &char| matches!(c, '\n' | '\r');
    let mut chunks = Vec::new();
    let mut current: Vec<char> = Vec::new();
    for c in text.chars() {
        if current.len() == MAX {
            // Carry the tail from the last non-break char onward, so the next
            // piece starts with that char rather than with a line break.
            let split = if is_break(&c) {
                current.iter().rposition(|ch| !is_break(ch)).filter(|&i| i > 0)
            } else {
                None
            };
            let carry = split.map(|i| current.split_off(i)).unwrap_or_default();
            chunks.push(current.iter().collect());
            current = carry;
        }
        current.push(c);
    }
    if !current.is_empty() {
        chunks.push(current.iter().collect());
    }
    chunks
}

fn insert_text_with_delay(text: &str, mac_delay_ms: u32) -> AppResult<()> {
    if text.is_empty() {
        return Ok(());
    }

    if !check_accessibility() {
        log::warn!("Accessibility permission not granted — skipping auto-paste");
        return Err(AppError::Clipboard(
            "Accessibility permission not granted. Go to System Settings → Privacy & Security → Accessibility and add this app.".into()
        ));
    }

    wait_for_modifiers_released()?;

    let typed_settings = Settings {
        mac_delay: mac_delay_ms,
        ..Settings::default()
    };
    let mut enigo = Enigo::new(&typed_settings)
        .map_err(|e| AppError::Clipboard(format!("Failed to create input simulator: {}", e)))?;
    for chunk in unicode_chunks(text) {
        enigo
            .text(&chunk)
            .map_err(|e| AppError::Clipboard(format!("Failed to insert text: {}", e)))?;
    }
    log::info!(
        "Text inserted directly into focused field ({} chars, mac_delay={}ms)",
        text.len(),
        mac_delay_ms,
    );
    Ok(())
}

/// Delete `placeholder` (presumed to be immediately before the caret) and
/// type `replacement`. If `replacement` is empty, the placeholder is just
/// deleted. The replacement is typed via the slow path (`insert_text_slow`)
/// since this is the user-visible final paste.
pub fn replace_placeholder(placeholder: &str, replacement: &str) -> AppResult<()> {
    replace_placeholder_inner(placeholder, replacement, /* slow_typing = */ true)
}

/// Fast variant of [`replace_placeholder`] that types the replacement at the
/// normal 12 ms delay instead of the slow final-paste delay. Used for the
/// `"Listening..."` → `"Rewriting..."` swap.
pub fn replace_placeholder_fast(placeholder: &str, replacement: &str) -> AppResult<()> {
    replace_placeholder_inner(placeholder, replacement, /* slow_typing = */ false)
}

fn send_backspaces(count: usize, mac_delay_ms: u32) -> AppResult<()> {
    if count == 0 {
        return Ok(());
    }
    let settings = Settings {
        mac_delay: mac_delay_ms,
        ..Settings::default()
    };
    let mut enigo = Enigo::new(&settings)
        .map_err(|e| AppError::Clipboard(format!("Failed to create input simulator: {}", e)))?;
    for _ in 0..count {
        enigo
            .key(Key::Backspace, Direction::Click)
            .map_err(|e| AppError::Clipboard(format!("Backspace failed: {}", e)))?;
    }
    Ok(())
}

fn match_placeholder_suffix<'a>(before: &'a str, placeholder: &str) -> Option<(&'a str, String)> {
    if let Some(prefix) = before.strip_suffix(placeholder) {
        return Some((prefix, placeholder.to_string()));
    }
    // Some macOS apps auto-replace "..." with U+2026 ("…").
    if placeholder.contains("...") {
        let smart = placeholder.replace("...", "\u{2026}");
        if let Some(prefix) = before.strip_suffix(&smart) {
            return Some((prefix, smart));
        }
    }
    None
}

fn remaining_placeholder_chars(
    expected_before: &str,
    matched_placeholder: &str,
    after: &str,
) -> usize {
    let Some(leftover) = after.strip_prefix(expected_before) else {
        return 0;
    };
    if leftover.is_empty() || !matched_placeholder.starts_with(leftover) {
        return 0;
    }
    leftover.chars().count()
}

#[cfg(target_os = "macos")]
fn read_focused_text_before_caret() -> Option<(String, bool)> {
    crate::ax::read_focused_text_before_caret()
}

#[cfg(not(target_os = "macos"))]
fn read_focused_text_before_caret() -> Option<(String, bool)> {
    None
}

fn replace_placeholder_inner(
    placeholder: &str,
    replacement: &str,
    slow_typing: bool,
) -> AppResult<()> {
    // Remove the placeholder with Backspace×N rather than a Shift+Arrow
    // selection. A synthesized Shift isn't always delivered by the macOS
    // event tap before we start typing (and can merge with a lingering
    // trigger modifier), so selection-based replacement intermittently failed
    // to select — the replacement landed *next to* the placeholder, leaving
    // e.g. "Rewriting..." in the final output. Backspaces are modifier-free
    // and deterministic. When Accessibility exposes the focused text, verify
    // the deletion and retry any dropped Backspaces so a leading "L" or "R"
    // isn't left behind.
    let len = placeholder.chars().count();
    if len > 0 {
        wait_for_modifiers_released()?;
        let verification = read_focused_text_before_caret().and_then(|(before, used_range)| {
            let (expected_before, matched) = match_placeholder_suffix(&before, placeholder)?;
            Some((expected_before.to_string(), matched, used_range))
        });
        let initial_backspaces = verification
            .as_ref()
            .map_or(len, |(_, matched, _)| matched.chars().count());
        send_backspaces(initial_backspaces, BACKSPACE_DELAY_MS)?;

        if let Some((expected_before, matched, used_range)) = verification {
            std::thread::sleep(std::time::Duration::from_millis(BACKSPACE_SETTLE_MS));
            for attempt in 0..MAX_VERIFY_RETRIES {
                let Some((after, after_used_range)) = read_focused_text_before_caret() else {
                    break;
                };
                if used_range && !after_used_range {
                    break;
                }
                let remaining = remaining_placeholder_chars(&expected_before, &matched, &after);
                if remaining == 0 {
                    break;
                }
                // Wait briefly and re-read so a slightly delayed Backspace isn't
                // mistaken for a dropped one.
                std::thread::sleep(std::time::Duration::from_millis(BACKSPACE_CONFIRM_MS));
                let Some((confirmed, confirmed_used_range)) = read_focused_text_before_caret()
                else {
                    break;
                };
                if used_range && !confirmed_used_range {
                    break;
                }
                let remaining =
                    remaining_placeholder_chars(&expected_before, &matched, &confirmed);
                if remaining == 0 {
                    break;
                }
                log::info!(
                    "Placeholder deletion left {} char(s) behind (attempt {}); retrying Backspace",
                    remaining,
                    attempt + 1,
                );
                send_backspaces(remaining, BACKSPACE_RETRY_DELAY_MS)?;
                std::thread::sleep(std::time::Duration::from_millis(BACKSPACE_SETTLE_MS));
            }
        } else if !replacement.is_empty() {
            // Brief settle so the Backspaces fully propagate before we type,
            // so the replacement doesn't race the deletion.
            std::thread::sleep(std::time::Duration::from_millis(BACKSPACE_SETTLE_MS));
        }
    }

    if replacement.is_empty() {
        log::info!("Deleted {}-char placeholder", len);
        return Ok(());
    }

    if slow_typing {
        insert_text_slow(replacement)?;
    } else {
        insert_text(replacement)?;
    }
    log::info!(
        "Replaced {}-char placeholder with {} chars (slow_typing={})",
        len,
        replacement.len(),
        slow_typing,
    );
    Ok(())
}

/// Highlight and delete the last `len` chars. Used by the pipeline cleanup
/// path when a placeholder is left over after a failure or empty rewrite.
pub fn delete_placeholder(placeholder: &str) -> AppResult<()> {
    replace_placeholder(placeholder, "")
}

pub fn copy_text<R: Runtime, T: Manager<R>>(manager: &T, text: &str) -> AppResult<()> {
    if text.is_empty() {
        return Ok(());
    }

    manager.clipboard().write_text(text).map_err(|error| {
        AppError::Clipboard(format!("Failed to copy text to clipboard: {}", error))
    })?;
    log::info!("Text copied to clipboard ({} chars)", text.len());
    Ok(())
}

/// Check if the app has Accessibility permission on macOS.
pub fn check_accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_accessibility_check()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn prompt_accessibility_permission() {
    #[cfg(target_os = "macos")]
    {
        match macos_prompt_accessibility_permission() {
            Some(true) | None => open_accessibility_settings(),
            Some(false) => {}
        }
    }
}

pub fn prompt_microphone_permission() {
    #[cfg(target_os = "macos")]
    {
        if macos_microphone_permission_state() == "granted" {
            return;
        }

        let _ = std::process::Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn();
    }
}

pub fn check_microphone_permission() -> String {
    #[cfg(target_os = "macos")]
    {
        macos_microphone_permission_state().to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "unsupported".into()
    }
}

#[cfg(target_os = "macos")]
fn open_accessibility_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

#[cfg(target_os = "macos")]
fn macos_accessibility_check() -> bool {
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    unsafe { AXIsProcessTrusted() }
}

#[cfg(target_os = "macos")]
fn macos_prompt_accessibility_permission() -> Option<bool> {
    use std::ffi::c_void;
    use std::ptr;

    type CFAllocatorRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFIndex = isize;
    type CFStringRef = *const c_void;
    type CFTypeRef = *const c_void;

    extern "C" {
        static kAXTrustedCheckOptionPrompt: CFStringRef;
        static kCFBooleanTrue: CFTypeRef;

        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFRelease(value: CFTypeRef);
    }

    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt as *const c_void];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            ptr::null(),
            ptr::null(),
        );

        if options.is_null() {
            return None;
        }

        let trusted = AXIsProcessTrustedWithOptions(options) != 0;
        CFRelease(options as CFTypeRef);
        Some(trusted)
    }
}

#[cfg(target_os = "macos")]
fn macos_microphone_permission_state() -> &'static str {
    use std::ffi::c_void;
    use std::mem;
    use std::ptr;

    type Id = *mut c_void;
    type Sel = *mut c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringEncoding = u32;
    type CFStringRef = *const c_void;

    const K_CFSTRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;

    extern "C" {
        fn CFStringCreateWithCString(
            alloc: CFAllocatorRef,
            c_str: *const std::ffi::c_char,
            encoding: CFStringEncoding,
        ) -> CFStringRef;
        fn CFRelease(value: CFStringRef);
        fn objc_getClass(name: *const std::ffi::c_char) -> Id;
        fn sel_registerName(name: *const std::ffi::c_char) -> Sel;
        fn objc_msgSend();
    }

    unsafe {
        let class = objc_getClass(b"AVCaptureDevice\0".as_ptr().cast());
        if class.is_null() {
            return "unknown";
        }

        let media_type = CFStringCreateWithCString(
            ptr::null(),
            b"soun\0".as_ptr().cast(),
            K_CFSTRING_ENCODING_UTF8,
        );
        if media_type.is_null() {
            return "unknown";
        }

        let selector = sel_registerName(b"authorizationStatusForMediaType:\0".as_ptr().cast());
        let msg_send: unsafe extern "C" fn(Id, Sel, CFStringRef) -> isize =
            mem::transmute(objc_msgSend as *const ());
        let status = msg_send(class, selector, media_type);
        CFRelease(media_type);

        match status {
            0 => "prompt",
            1 | 2 => "denied",
            3 => "granted",
            _ => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_never_start_with_a_line_break() {
        let text = format!("{}\n\nSecond paragraph that is long enough\n{}", "a".repeat(20), "b".repeat(19));
        let chunks = unicode_chunks(&text);
        assert_eq!(chunks.concat(), text);
        for chunk in &chunks {
            assert!(chunk.chars().count() <= 20);
            assert!(!chunk.starts_with(['\n', '\r']), "chunk starts with a break: {:?}", chunk);
        }
    }

    #[test]
    fn placeholder_suffix_matches_ascii_and_smart_ellipsis() {
        assert_eq!(
            match_placeholder_suffix("Hello Listening...", "Listening..."),
            Some(("Hello ", "Listening...".to_string()))
        );
        assert_eq!(
            match_placeholder_suffix("Hello Listening\u{2026}", "Listening..."),
            Some(("Hello ", "Listening\u{2026}".to_string()))
        );
        assert_eq!(
            match_placeholder_suffix("Hello world", "Listening..."),
            None
        );
    }

    #[test]
    fn remaining_placeholder_chars_catches_leftover_prefix_without_eating_user_text() {
        // 1 dropped Backspace leaves "L" from "Listening..."
        assert_eq!(
            remaining_placeholder_chars("", "Listening...", "L"),
            1
        );
        // Multiple dropped Backspaces
        assert_eq!(
            remaining_placeholder_chars("Prefix ", "Listening...", "Prefix Lis"),
            3
        );
        // User text ending in "L" is preserved once placeholder is gone
        assert_eq!(
            remaining_placeholder_chars("HTML", "Listening...", "HTML"),
            0
        );
        // User text ending in "L" plus 1 dropped Backspace only deletes the stray "L"
        assert_eq!(
            remaining_placeholder_chars("HTML", "Listening...", "HTMLL"),
            1
        );
        // Unrelated text or over-deletion never triggers extra Backspaces
        assert_eq!(
            remaining_placeholder_chars("Hello ", "Listening...", "Hello"),
            0
        );
        assert_eq!(
            remaining_placeholder_chars("Hello ", "Listening...", "Hello X"),
            0
        );
    }
}
