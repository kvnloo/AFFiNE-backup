import UIKit

@MainActor
final class ShellAccessibilityBridge: NSObject {
  private weak var controller: MetalHostViewController?
  private var elements: [String: ShellAccessibilityElement] = [:]
  private var elementOrder: [String] = []
  private var lastPublishCount: UInt64?
  private var lastViewport: CGRect = .null

  var accessibilityEnabled = {
    UIAccessibility.isVoiceOverRunning || UIAccessibility.isSwitchControlRunning
  }

  init(controller: MetalHostViewController) {
    self.controller = controller
    super.init()
    let center = NotificationCenter.default
    for name in [
      UIAccessibility.voiceOverStatusDidChangeNotification,
      UIAccessibility.switchControlStatusDidChangeNotification,
    ] {
      center.addObserver(
        self, selector: #selector(handleAccessibilityStatusChange(_:)), name: name, object: nil)
    }
  }

  @objc private func handleAccessibilityStatusChange(_ notification: Notification) {
    refresh()
  }

  func refresh() {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, accessibilityEnabled()
    else {
      clear()
      return
    }
    let view = controller.textHostView
    let viewport = view.bounds
    let publishCount = affine_ios_host_shell_accessibility_publish_count(host)
    guard publishCount != 0, publishCount != lastPublishCount || viewport != lastViewport else {
      return
    }
    guard let raw = affine_ios_host_shell_accessibility_json(host) else {
      clear()
      return
    }
    let json = Data(bytes: raw, count: strlen(raw))
    affine_ios_string_free(raw)
    guard let tree = try? JSONDecoder().decode(Tree.self, from: json) else {
      clear()
      return
    }
    lastPublishCount = publishCount
    lastViewport = viewport

    var pending = [tree.rootId]
    var visited = Set<String>()
    var next: [String: ShellAccessibilityElement] = [:]
    var order: [String] = []
    while let id = pending.popLast() {
      guard visited.insert(id).inserted,
        let node = tree.nodes[id], node.id == id, !node.state.hidden
      else { continue }
      pending.append(contentsOf: node.children.reversed())
      guard let traits = node.traits, !node.name.isEmpty || node.value?.isEmpty == false,
        let originalFrame = node.bounds.rect,
        let visible = Self.visibleFrameAndTapPoint(original: originalFrame, viewport: viewport)
      else { continue }

      let element = elements[id] ?? ShellAccessibilityElement(
        id: id, bridge: self, container: view)
      element.accessibilityLabel = node.name
      element.accessibilityValue = node.readableValue
      element.accessibilityTraits = traits
      element.accessibilityFrameInContainerSpace = visible.frame
      element.canActivate = node.canActivate
      next[id] = element
      order.append(id)
    }
    elements = next
    guard order != elementOrder else { return }
    elementOrder = order
    view.accessibilityElements = order.compactMap { next[$0] }
    UIAccessibility.post(notification: .layoutChanged, argument: nil)
  }

  func clear() {
    if !elementOrder.isEmpty {
      controller?.textHostView.accessibilityElements = nil
    }
    elements.removeAll()
    elementOrder.removeAll()
    lastPublishCount = nil
    lastViewport = .null
  }

  fileprivate func perform(_ element: ShellAccessibilityElement, focus: Bool) -> Bool {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, accessibilityEnabled(),
      elements[element.id] === element, focus || element.canActivate
    else { return false }
    let result = element.id.withCString {
      affine_ios_host_shell_perform_accessibility_action(host, $0, focus)
    }
    switch result {
    case 1:
      if !focus { controller.textHostView.handleForwardedTouchCompletion() }
      controller.wakeDisplayLink()
      return true
    case -1 where !focus:
      let view = controller.textHostView
      guard let visible = Self.visibleFrameAndTapPoint(
        original: element.accessibilityFrameInContainerSpace, viewport: view.bounds)
      else { return false }
      return view.dispatchAccessibilityTap(at: visible.tapPoint)
    default:
      return false
    }
  }

  static func visibleFrameAndTapPoint(original: CGRect, viewport: CGRect)
    -> (frame: CGRect, tapPoint: CGPoint)?
  {
    let frame = original.intersection(viewport)
    guard !frame.isNull, !frame.isEmpty else { return nil }
    return (frame, CGPoint(x: frame.midX, y: frame.midY))
  }

  private struct Tree: Decodable {
    let rootId: String
    let nodes: [String: Node]
  }

  private struct Node: Decodable {
    let id: String
    let role: String
    let name: String
    let value: String?
    let state: State
    let bounds: Bounds
    let children: [String]

    var traits: UIAccessibilityTraits? {
      var traits: UIAccessibilityTraits
      switch role {
      case "button", "tab", "listItem": traits = .button
      case "link": traits = .link
      case "heading": traits = .header
      case "image": traits = .image
      case "textField": traits = id == "mobile.search.input" ? .searchField : .none
      case "alert", "status": traits = .staticText
      case "region", "document":
        guard children.isEmpty else { return nil }
        traits = .staticText
      default: return nil
      }
      if state.checked != nil, traits.contains(.button), #available(iOS 17.0, *) {
        traits.insert(.toggleButton)
      }
      if state.selected { traits.insert(.selected) }
      if state.disabled { traits.insert(.notEnabled) }
      return traits
    }

    var canActivate: Bool {
      !state.disabled && ["button", "tab", "listItem", "link", "textField"].contains(role)
    }

    var readableValue: String? {
      if let value { return value }
      if let checked = state.checked {
        return checked ? NSLocalizedString("On", comment: "Accessibility toggle state")
          : NSLocalizedString("Off", comment: "Accessibility toggle state")
      }
      if let expanded = state.expanded {
        return expanded ? NSLocalizedString("Expanded", comment: "Accessibility disclosure state")
          : NSLocalizedString("Collapsed", comment: "Accessibility disclosure state")
      }
      return nil
    }
  }

  private struct State: Decodable {
    let disabled: Bool
    let selected: Bool
    let checked: Bool?
    let expanded: Bool?
    let hidden: Bool
  }

  private struct Bounds: Decodable {
    let x: CGFloat
    let y: CGFloat
    let width: CGFloat
    let height: CGFloat

    var rect: CGRect? {
      guard x.isFinite, y.isFinite, width.isFinite, height.isFinite,
        width > 0, height > 0
      else { return nil }
      return CGRect(x: x, y: y, width: width, height: height)
    }
  }
}

@MainActor
private final class ShellAccessibilityElement: UIAccessibilityElement {
  let id: String
  weak var bridge: ShellAccessibilityBridge?
  var canActivate = false

  init(id: String, bridge: ShellAccessibilityBridge, container: UIView) {
    self.id = id
    self.bridge = bridge
    super.init(accessibilityContainer: container)
    isAccessibilityElement = true
    accessibilityIdentifier = id
  }

  override func accessibilityElementDidBecomeFocused() {
    _ = bridge?.perform(self, focus: true)
  }

  override func accessibilityActivate() -> Bool {
    bridge?.perform(self, focus: false) ?? false
  }
}
