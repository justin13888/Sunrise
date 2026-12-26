import Foundation

/// The capture field: what asks for it, when it is shown and what fills it.
///
/// Split out of ``AppSurfaces``, which sits at SwiftLint's `file_length`
/// limit.
extension AppSurfaces {
    /// Put a capture field in front of the user, over whatever they were doing.
    ///
    /// One entry point on both platforms, so that a hotkey, a menu item, a
    /// Control Center control, a widget tap and a `sunrise://capture` link all
    /// reach capture the same way. What appears differs: a borderless panel
    /// on macOS, a sheet on iOS.
    ///
    /// A no-op with an explanation rather than a crash when the vault is not
    /// open: capture writes, and a field that silently discarded what someone
    /// typed into it is worse than one that never appeared.
    ///
    /// Cleared when it was not already up: a field still holding last night's
    /// half-typed line commits the wrong thing the first time someone adds it
    /// without reading it. A field that is up keeps its line, whatever asks
    /// for it again, and `prefill` waits its turn: the field is one line, so
    /// two texts in it would be one task.
    func openQuickCapture(prefill: String = "") {
        guard let capture else {
            Platform.refusalFeedback()
            return
        }
        let isInTheField = isCapturing && capture.text == prefill
        if !prefill.isEmpty, !isInTheField { requests.queue(captureText: prefill) }
        if !isCapturing {
            capture.clear()
            captureTextIsALinks = false
            isCapturing = true
        }
        showCaptureField()
    }

    /// Show the field that was asked for, unless the recovery-code or restore
    /// sheet is up. ``RunsShellRequests`` asks again when that sheet goes.
    func showCaptureField() {
        guard isCapturing, session?.coversTheShell != true else { return }
        fillCaptureField()
        #if os(macOS)
        panel?.present()
        #endif
    }

    /// Put the next text a link brought in the field, if the field is free.
    /// Called as it is shown, and as each line is saved.
    func fillCaptureField() {
        guard isCapturing, let capture, capture.text.trimmed.isEmpty,
              let text = requests.takeCaptureText() else { return }
        capture.text = text
        captureTextIsALinks = true
    }

    /// The field has been dismissed.
    func captureDismissed() {
        isCapturing = false
        #if os(macOS)
        openNextCapture()
        #endif
    }

    /// Open the field again for a text that waited for it. On iOS once the
    /// sheet is off screen, because one asked for while it leaves is not shown.
    func openNextCapture() {
        guard capture != nil, !isCapturing, !requests.captureTexts.isEmpty else { return }
        openQuickCapture()
    }

    /// Make these surfaces the ones ``QuickCaptureRequest`` opens the field on.
    /// Called from `init`.
    func installCaptureRequestPresenter() {
        QuickCaptureRequest.presenter = { [weak self] in self?.presentRequestedCapture() ?? false }
    }

    /// Answer a capture widget tapped before a vault was open (a cold launch).
    /// Called at the end of `attach(bridge:)`, once the field exists.
    func answerPendingCaptureRequest() {
        if QuickCaptureRequest.takePending() { openQuickCapture() }
    }

    /// Open quick capture for ``QuickCaptureRequest``, or return `false` with
    /// no refusal feedback: the request is kept, and `attach` answers it.
    func presentRequestedCapture() -> Bool {
        guard capture != nil else { return false }
        openQuickCapture()
        return true
    }
}
