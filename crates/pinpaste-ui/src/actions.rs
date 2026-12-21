use gpui::{App, KeyBinding, actions};

actions!(
    pinpaste,
    [
        CancelSnip,
        CommitCopy,
        CopySnipImmediate,
        CommitSave,
        CommitSaveAs,
        CommitPin,
        CommitOcr,
        CopyColor,
        SelectFullscreen,
        HistoryPrev,
        HistoryNext,
        UndoAnnotation,
        RedoAnnotation,
        NudgeUp,
        NudgeDown,
        NudgeLeft,
        NudgeRight,
        NudgeUpFast,
        NudgeDownFast,
        NudgeLeftFast,
        NudgeRightFast,
        ToggleColorFormat,
        SelectToolSelect,
        SelectToolRect,
        SelectToolEllipse,
        SelectToolArrow,
        SelectToolLine,
        SelectToolBrush,
        SelectToolHighlighter,
        SelectToolSpotlight,
        SelectToolStepNumber,
        SelectToolMosaic,
        SelectToolBlur,
        SelectToolText,
        SelectToolEraser,
        DeleteSelectedAnnotation,
        HidePin,
        ClosePin,
        CopyPin,
        SavePin,
        SavePinAs,
        OcrPin,
        ResetPinScale,
        TogglePinThumbnail,
        TogglePinAnnotate,
        UndoPinAnnotation,
        RedoPinAnnotation,
        CopyPinColor,
        TogglePinColorFormat,
        TogglePinColorPicker,
        PinOpacityDown,
        PinOpacityUp,
        PinNudgeUp,
        PinNudgeDown,
        PinNudgeLeft,
        PinNudgeRight,
        PinNudgeUpFast,
        PinNudgeDownFast,
        PinNudgeLeftFast,
        PinNudgeRightFast,
        RotatePinCw,
        RotatePinCcw,
        FlipPinHorizontal,
        FlipPinVertical,
        TogglePinClickThrough,
        OpenPreferences,
        CheckForUpdates,
        QuitApp,
    ]
);

pub const CTX_SNIP_OVERLAY: &str = "SnipOverlay";
pub const CTX_SNIP_TEXT_INPUT: &str = "SnipTextInput";
pub const CTX_PIN_WINDOW: &str = "PinWindow";
pub const CTX_PIN_ANNOTATE: &str = "PinAnnotate";

pub fn default_keybindings() -> Vec<KeyBinding> {
    #[cfg(target_os = "macos")]
    let primary_bindings = [
        KeyBinding::new("cmd-a", SelectFullscreen, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-c", CopySnipImmediate, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-s", CommitSave, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-shift-s", CommitSaveAs, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-t", CommitPin, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-t", CommitPin, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-z", UndoAnnotation, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-shift-z", RedoAnnotation, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("cmd-c", CopyPin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("cmd-s", SavePin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("cmd-shift-s", SavePinAs, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("cmd-z", UndoPinAnnotation, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("cmd-shift-z", RedoPinAnnotation, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("cmd-c", CopyPin, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("cmd-s", SavePin, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("cmd-shift-s", SavePinAs, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("cmd-z", UndoPinAnnotation, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("cmd-shift-z", RedoPinAnnotation, Some(CTX_PIN_ANNOTATE)),
    ];

    #[cfg(not(target_os = "macos"))]
    let primary_bindings = [
        KeyBinding::new("ctrl-a", SelectFullscreen, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-c", CopySnipImmediate, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-s", CommitSave, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-shift-s", CommitSaveAs, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-t", CommitPin, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-z", UndoAnnotation, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-shift-z", RedoAnnotation, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("ctrl-c", CopyPin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("ctrl-s", SavePin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("ctrl-shift-s", SavePinAs, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("ctrl-z", UndoPinAnnotation, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("ctrl-shift-z", RedoPinAnnotation, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("ctrl-c", CopyPin, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("ctrl-s", SavePin, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("ctrl-shift-s", SavePinAs, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("ctrl-z", UndoPinAnnotation, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("ctrl-shift-z", RedoPinAnnotation, Some(CTX_PIN_ANNOTATE)),
    ];

    let mut bindings = vec![
        // Snip overlay bindings (disabled automatically when CTX_SNIP_TEXT_INPUT is active)
        KeyBinding::new("escape", CancelSnip, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("enter", CommitCopy, Some(CTX_SNIP_OVERLAY)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("o", CommitOcr, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("c", CopyColor, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new(",", HistoryPrev, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new(".", HistoryNext, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("up", NudgeUp, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("down", NudgeDown, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("left", NudgeLeft, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("right", NudgeRight, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("w", NudgeUp, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("s", NudgeDown, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("a", NudgeLeft, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("d", NudgeRight, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-up", NudgeUpFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-down", NudgeDownFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-left", NudgeLeftFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-right", NudgeRightFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-w", NudgeUpFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-s", NudgeDownFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-a", NudgeLeftFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift-d", NudgeRightFast, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("shift", ToggleColorFormat, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("v", SelectToolSelect, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("1", SelectToolRect, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("2", SelectToolEllipse, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("3", SelectToolArrow, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("4", SelectToolLine, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("5", SelectToolBrush, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("6", SelectToolHighlighter, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("h", SelectToolSpotlight, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("n", SelectToolStepNumber, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("7", SelectToolMosaic, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("8", SelectToolText, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("9", SelectToolBlur, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new("0", SelectToolEraser, Some(CTX_SNIP_OVERLAY)),
        KeyBinding::new(
            "backspace",
            DeleteSelectedAnnotation,
            Some(CTX_SNIP_OVERLAY),
        ),
        KeyBinding::new("delete", DeleteSelectedAnnotation, Some(CTX_SNIP_OVERLAY)),
        // Pin window bindings
        KeyBinding::new("escape", HidePin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("space", TogglePinAnnotate, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("backspace", ClosePin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("delete", ClosePin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("0", ResetPinScale, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("t", TogglePinThumbnail, Some(CTX_PIN_WINDOW)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("o", OcrPin, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("c", CopyPinColor, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift", TogglePinColorFormat, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("alt-c", TogglePinColorPicker, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("-", PinOpacityDown, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("=", PinOpacityUp, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("up", PinNudgeUp, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("down", PinNudgeDown, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("left", PinNudgeLeft, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("right", PinNudgeRight, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift-up", PinNudgeUpFast, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift-down", PinNudgeDownFast, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift-left", PinNudgeLeftFast, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift-right", PinNudgeRightFast, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("r", RotatePinCw, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("shift-r", RotatePinCcw, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("1", FlipPinHorizontal, Some(CTX_PIN_WINDOW)),
        KeyBinding::new("2", FlipPinVertical, Some(CTX_PIN_WINDOW)),
        // Pin in-place annotation mode bindings (`1`–`7`, `N`, `0`, `V` switch tools instead of flipping/resetting pin,
        // and `Del`/`Backspace` only deletes the selected annotation without destroying the pin!)
        KeyBinding::new("escape", HidePin, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("space", TogglePinAnnotate, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new(
            "backspace",
            DeleteSelectedAnnotation,
            Some(CTX_PIN_ANNOTATE),
        ),
        KeyBinding::new("delete", DeleteSelectedAnnotation, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("v", SelectToolSelect, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("1", SelectToolRect, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("2", SelectToolEllipse, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("3", SelectToolArrow, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("5", SelectToolBrush, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("n", SelectToolStepNumber, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("7", SelectToolMosaic, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("9", SelectToolBlur, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("0", SelectToolEraser, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("up", PinNudgeUp, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("down", PinNudgeDown, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("left", PinNudgeLeft, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("right", PinNudgeRight, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("shift-up", PinNudgeUpFast, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("shift-down", PinNudgeDownFast, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("shift-left", PinNudgeLeftFast, Some(CTX_PIN_ANNOTATE)),
        KeyBinding::new("shift-right", PinNudgeRightFast, Some(CTX_PIN_ANNOTATE)),
    ];
    bindings.extend(primary_bindings);
    let (settings, check, quit) = if cfg!(target_os = "macos") {
        ("cmd-,", "cmd-shift-u", "cmd-q")
    } else {
        ("ctrl-,", "ctrl-shift-u", "ctrl-q")
    };
    let context = Some("!HotkeyRecorder");
    bindings.push(KeyBinding::new(settings, OpenPreferences, context));
    bindings.push(KeyBinding::new(quit, QuitApp, context));
    if pinpaste_platform::updates::Channel::detect().direct() {
        bindings.push(KeyBinding::new(check, CheckForUpdates, context));
    }
    bindings
}

pub fn register_default_keybindings(cx: &mut App) {
    cx.bind_keys(default_keybindings());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keybindings_parse_without_panic() {
        let bindings = default_keybindings();
        assert!(!bindings.is_empty());
    }
}
