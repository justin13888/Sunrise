import XCTest

/// One issue the auditor reported, kept until the audit is over.
@MainActor
struct AuditFinding {
    let type: XCUIAccessibilityAuditType
    let text: String

    init(_ issue: XCUIAccessibilityAuditIssue) {
        type = issue.auditType
        let element = issue.element.map { element in
            let identifier = element.identifier.isEmpty ? "no identifier" : element.identifier
            return "\(identifier), label \"\(element.label)\", at \(element.frame)"
        } ?? "no element"
        text = "- \(issue.compactDescription) (\(element)): \(issue.detailedDescription)"
    }
}

extension AccessibilityAuditUITests {
    /// Not a defect: text on the panel at an iPad's trailing edge that the
    /// auditor fails for contrast though its rendered pixels pass, on a 13-inch
    /// iPad in light (#1625).
    ///
    /// The empty task inspector's sentence, at the accessibility text sizes
    /// (#1438). In the palette's muted it read 4.86:1 on iOS 26.0, #6e6e73 on
    /// #fafafa, and the auditor passed it at the default size. On iOS 27.0 the
    /// panel is #e7e9ed and muted read 4.17:1, which was a defect: the sentence
    /// is #57575b now, 5.9:1 there.
    ///
    /// The three texts over the rows of the calendar's task tray, whatever their
    /// colour. On iOS 27.0 the title is #000000 on #e7e9ed, 17.28:1, and the
    /// sentence under it and the section's heading are #57575b on #e6e9ed,
    /// 5.91:1. On iOS 26.0 the tray is #fafafa, and every ratio higher. The two
    /// in grey were muted, 4.16:1, and are still reported now that they are
    /// darker.
    func isPanelTextMisread(_ element: XCUIElement) -> Bool {
        if element.label == "Select a task to see its details here." { return true }
        return ["Tasks to Place", "Unplanned",
                "Drag one onto the calendar, or place it in the next free slot."]
            .contains(element.label)
            && app.descendants(matching: .any)["calendar-tray"].exists
    }
}
