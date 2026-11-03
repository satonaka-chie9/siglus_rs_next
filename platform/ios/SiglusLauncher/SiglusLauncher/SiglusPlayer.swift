import SwiftUI
import UIKit
import QuartzCore

// MARK: - Rust FFI (iOS host-mode)

@_silgen_name("siglus_ios_create")
private func siglus_ios_create(
    _ uiView: UnsafeMutableRawPointer,
    _ widthPx: UInt32,
    _ heightPx: UInt32,
    _ nativeScaleFactor: Double,
    _ gameRootUtf8: UnsafePointer<CChar>
) -> UnsafeMutableRawPointer?

@_silgen_name("siglus_ios_step")
private func siglus_ios_step(_ handle: UnsafeMutableRawPointer?, _ dtMs: UInt32) -> Int32

@_silgen_name("siglus_ios_resize")
private func siglus_ios_resize(_ handle: UnsafeMutableRawPointer?, _ widthPx: UInt32, _ heightPx: UInt32) -> Void

@_silgen_name("siglus_ios_resize_viewport")
private func siglus_ios_resize_viewport(
    _ handle: UnsafeMutableRawPointer?,
    _ widthPx: UInt32,
    _ heightPx: UInt32,
    _ viewportX: UInt32,
    _ viewportY: UInt32,
    _ viewportWidth: UInt32,
    _ viewportHeight: UInt32
) -> Void

@_silgen_name("siglus_ios_logical_size")
private func siglus_ios_logical_size(
    _ handle: UnsafeMutableRawPointer?,
    _ widthOut: UnsafeMutablePointer<UInt32>?,
    _ heightOut: UnsafeMutablePointer<UInt32>?
) -> Void

@_silgen_name("siglus_ios_destroy")
private func siglus_ios_destroy(_ handle: UnsafeMutableRawPointer?) -> Void

@_silgen_name("siglus_ios_touch")
private func siglus_ios_touch(_ handle: UnsafeMutableRawPointer?, _ phase: Int32, _ xPoints: Double, _ yPoints: Double) -> Void

@_silgen_name("siglus_ios_right_button")
private func siglus_ios_right_button(_ handle: UnsafeMutableRawPointer?, _ pressed: Int32) -> Void

@_silgen_name("siglus_ios_wheel")
private func siglus_ios_wheel(_ handle: UnsafeMutableRawPointer?, _ deltaY: Int32) -> Void

@_silgen_name("siglus_ios_text_input")
private func siglus_ios_text_input(_ handle: UnsafeMutableRawPointer?, _ textUtf8: UnsafePointer<CChar>?) -> Void

@_silgen_name("siglus_ios_ime_preedit")
private func siglus_ios_ime_preedit(
    _ handle: UnsafeMutableRawPointer?,
    _ textUtf8: UnsafePointer<CChar>?,
    _ cursorStart: Int32,
    _ cursorEnd: Int32
) -> Void

@_silgen_name("siglus_ios_key_down")
private func siglus_ios_key_down(_ handle: UnsafeMutableRawPointer?, _ keyCode: Int32) -> Void

@_silgen_name("siglus_ios_key_up")
private func siglus_ios_key_up(_ handle: UnsafeMutableRawPointer?, _ keyCode: Int32) -> Void

/// 1 while a focused editbox wants the soft keyboard; then `outXywh` receives
/// the caret rect in logical game coordinates.
@_silgen_name("siglus_ios_ime_area")
private func siglus_ios_ime_area(_ handle: UnsafeMutableRawPointer?, _ outXywh: UnsafeMutablePointer<Int32>?) -> Int32

typealias SiglusMessageboxCallback = @convention(c) (
    UnsafeMutableRawPointer?,
    UInt64,
    Int32,
    UnsafePointer<CChar>?,
    UnsafePointer<CChar>?
) -> Void

@_silgen_name("siglus_ios_set_native_messagebox_callback")
private func siglus_ios_set_native_messagebox_callback(
    _ handle: UnsafeMutableRawPointer?,
    _ callback: SiglusMessageboxCallback?,
    _ userData: UnsafeMutableRawPointer?
) -> Void

@_silgen_name("siglus_ios_submit_messagebox_result")
private func siglus_ios_submit_messagebox_result(_ handle: UnsafeMutableRawPointer?, _ requestId: UInt64, _ value: Int64) -> Void

private func siglusFallbackMessageboxValue(kind: Int32) -> Int64 {
    switch kind {
    case 0: return 0
    case 1: return 1
    case 2: return 1
    case 3: return 2
    default: return 0
    }
}

@_cdecl("siglus_ios_messagebox_callback")
func siglus_ios_messagebox_callback(
    userData: UnsafeMutableRawPointer?,
    requestId: UInt64,
    kind: Int32,
    titleUtf8: UnsafePointer<CChar>?,
    messageUtf8: UnsafePointer<CChar>?
) {
    guard let userData else { return }
    let controller = Unmanaged<SiglusPlayerViewController>.fromOpaque(userData).takeUnretainedValue()
    let title = titleUtf8.map { String(cString: $0) } ?? "Siglus"
    let message = messageUtf8.map { String(cString: $0) } ?? ""
    DispatchQueue.main.async {
        controller.showNativeMessagebox(requestId: requestId, kind: kind, title: title, message: message)
    }
}

// MARK: - Metal-backed UIView for wgpu

/// Presents the VM frames and turns touches into mouse input with the same
/// grammar as the Android viewer: a one-finger tap or drag moves the pointer
/// and presses the left button, a two-finger tap is a right click, and a
/// vertical two-finger swipe is the mouse wheel.
final class SiglusMetalView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }

    // phase: 0 began, 1 moved, 2 ended, 3 cancelled
    var onTouch: ((Int32, Double, Double) -> Void)?
    /// Right button edge, from the two-finger tap.
    var onRightButton: ((Bool) -> Void)?
    /// Mouse-wheel notch in VM delta units, from the two-finger swipe.
    var onWheel: ((Int32) -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true
        backgroundColor = .black
        isUserInteractionEnabled = true
        isMultipleTouchEnabled = true
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        isOpaque = true
        backgroundColor = .black
        isUserInteractionEnabled = true
        isMultipleTouchEnabled = true
    }

    func configureScale(_ scale: CGFloat) {
        contentScaleFactor = scale
        if let layer = self.layer as? CAMetalLayer {
            layer.contentsScale = scale
        }
    }

    func configureDrawableSize(_ size: CGSize) {
        if let layer = self.layer as? CAMetalLayer {
            layer.drawableSize = size
        }
    }

    // MARK: Gesture grammar

    /// The VM registers a click only when it can observe the press in one pump
    /// and the release in a later one, so a tap never delivers both edges at
    /// once.  This is how long the right button stays held before its release
    /// follows; the script has to poll the pressed state at least once in that
    /// window, so it is deliberately longer than one frame.
    private static let rightButtonHold: TimeInterval = 0.12
    /// Vertical two-finger travel (points) that makes one mouse-wheel notch.
    private static let wheelStep: CGFloat = 48
    /// One wheel notch in VM delta units (matches the desktop LineDelta*120 mapping).
    private static let wheelNotch: Int32 = 120

    private var multiTouch = false
    private var leftDown = false
    private var rightDown = false
    private var lastPoint: CGPoint = .zero
    /// The finger that started the gesture; it owns the pointer position.
    private var trackedTouch: UITouch?
    private var wheelAnchorY: CGFloat = 0
    private var wheelAccum: CGFloat = 0
    private var wheelUsed = false
    private var pendingRightRelease: DispatchWorkItem?
    /// Display-link ticks since the player started.  The engine only runs its
    /// script once per tick, so a press and a release that both arrive between
    /// two ticks are a single, invisible event to it.
    private var pumpSeq: UInt64 = 0
    /// The tick the current press was delivered in, and a release that has to
    /// wait for the next one.  Without this a quick tap never registers as a
    /// click on the OBJECT-button screens, while the same tap held for two
    /// frames does.
    private var downPumpSeq: UInt64 = 0
    private var pendingRelease: (phase: Int32, point: CGPoint)?

    private func deliver(_ phase: Int32, at point: CGPoint) {
        onTouch?(phase, Double(point.x), Double(point.y))
    }

    private func sendTouch(_ phase: Int32) {
        if phase == 0 {
            // A new press must never overtake the release it follows, and that
            // release belongs to the previous position, not to this one.
            flushPendingRelease(force: true)
            downPumpSeq = pumpSeq
            deliver(0, at: lastPoint)
            return
        }
        if (phase == 2 || phase == 3) && pumpSeq == downPumpSeq {
            // The press has not been seen by a pump yet: hold the release until
            // the next tick so the engine can observe press, then release.
            pendingRelease = (phase, lastPoint)
            return
        }
        deliver(phase, at: lastPoint)
    }

    /// Called by the player once per display-link tick after the script ran.
    func notePump() {
        pumpSeq += 1
        flushPendingRelease(force: false)
    }

    private func flushPendingRelease(force: Bool) {
        guard let pending = pendingRelease else { return }
        if !force && pumpSeq <= downPumpSeq { return }
        pendingRelease = nil
        deliver(pending.phase, at: pending.point)
    }

    private func triggerRightClick() {
        // Move the pointer first, then hold the button across pumps so the
        // engine sees a press followed by a release.
        sendTouch(1)
        rightDown = true
        onRightButton?(true)
        pendingRightRelease?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self = self, self.rightDown else { return }
            self.rightDown = false
            self.pendingRightRelease = nil
            self.onRightButton?(false)
        }
        pendingRightRelease = work
        DispatchQueue.main.asyncAfter(
            deadline: .now() + SiglusMetalView.rightButtonHold,
            execute: work
        )
    }

    private func releaseRightButton() {
        guard rightDown else { return }
        rightDown = false
        pendingRightRelease?.cancel()
        pendingRightRelease = nil
        onRightButton?(false)
    }

    private func resetGesture() {
        multiTouch = false
        leftDown = false
        wheelAnchorY = 0
        wheelAccum = 0
        wheelUsed = false
        trackedTouch = nil
    }

    /// The fingers that are still on the glass.  UIKit also reports touches that
    /// just lifted or were cancelled through `allTouches`, so filter by phase.
    private func activeTouches(_ touches: Set<UITouch>, _ event: UIEvent?) -> [UITouch] {
        let active = (event?.allTouches ?? touches).filter {
            $0.phase == .began || $0.phase == .moved || $0.phase == .stationary
        }
        return Array(active)
    }

    private func averageY(_ touches: [UITouch]) -> CGFloat {
        guard !touches.isEmpty else { return lastPoint.y }
        var sum: CGFloat = 0
        for t in touches {
            sum += t.location(in: self).y
        }
        return sum / CGFloat(touches.count)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let active = activeTouches(touches, event)
        if active.count >= 2 {
            guard !multiTouch else { return }
            // The gesture is a right click or a wheel swipe now, so release the
            // left button that the first finger is holding.
            multiTouch = true
            if leftDown {
                leftDown = false
                sendTouch(2)
            }
            wheelAnchorY = averageY(active)
            wheelAccum = 0
            return
        }
        guard let t = touches.first else { return }
        trackedTouch = t
        lastPoint = t.location(in: self)
        multiTouch = false
        wheelUsed = false
        wheelAccum = 0
        // Press right away: the release follows when the finger lifts, which is
        // a later pump, and that is what the engine counts as a click.
        leftDown = true
        sendTouch(0)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        let active = activeTouches(touches, event)
        if multiTouch {
            // While two fingers are down the pointer stays where it is and only
            // the wheel moves.  Once one of them lifts the gesture is over as far
            // as the VM is concerned, so a lone remaining finger must not drag.
            guard active.count >= 2 else { return }
            let y = averageY(active)
            wheelAccum += y - wheelAnchorY
            wheelAnchorY = y
            while abs(wheelAccum) >= SiglusMetalView.wheelStep {
                // Swipe down = wheel up (open backlog), swipe up = advance.
                let up = wheelAccum > 0
                onWheel?(up ? SiglusMetalView.wheelNotch : -SiglusMetalView.wheelNotch)
                wheelAccum += up ? -SiglusMetalView.wheelStep : SiglusMetalView.wheelStep
                wheelUsed = true
            }
            return
        }
        guard !active.isEmpty else { return }
        let t = active.first { $0 === trackedTouch } ?? active[0]
        lastPoint = t.location(in: self)
        sendTouch(1)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard activeTouches(touches, event).isEmpty else {
            // One finger lifted but the gesture continues; wait for the last one
            // so a two-finger tap still ends as a single right click.
            return
        }
        if let t = touches.first {
            lastPoint = t.location(in: self)
        }
        if multiTouch {
            if !wheelUsed {
                triggerRightClick()
            }
        } else if leftDown {
            leftDown = false
            sendTouch(2)
        } else {
            sendTouch(1)
        }
        resetGesture()
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if leftDown {
            leftDown = false
            sendTouch(3)
        }
        releaseRightButton()
        resetGesture()
    }
}

// MARK: - Soft-keyboard anchor

/// A 1px invisible text field that owns the keyboard while an in-game editbox
/// has focus.  The engine draws and stores the editbox text itself, so the
/// field is only the responder the system keyboard (and its Japanese conversion)
/// talks to: the player diffs its content, forwards what changed to the VM, and
/// empties it again.  A delete on the empty field is what the soft keyboard's
/// backspace becomes.
final class SiglusKeyboardField: UITextField {
    var onDeleteWhenEmpty: (() -> Void)?

    override func deleteBackward() {
        let marked = (self as? UITextInput)?.markedTextRange
        if (text ?? "").isEmpty && marked == nil {
            onDeleteWhenEmpty?()
            return
        }
        super.deleteBackward()
    }
}

// MARK: - UIViewController that owns the engine + CADisplayLink

final class SiglusPlayerViewController: UIViewController {
    private let gameRoot: String
    private let onExit: () -> Void

    private var metalView: SiglusMetalView { view as! SiglusMetalView }

    private var handle: UnsafeMutableRawPointer? = nil
    private var displayLink: CADisplayLink? = nil
    private var lastTimestamp: CFTimeInterval? = nil

    private var lastDrawableSizePx: (UInt32, UInt32) = (0, 0)
    private var lastScale: Double = 0.0
    private var logicalSize: (UInt32, UInt32) = (1280, 720)
    private var viewportPx: (UInt32, UInt32, UInt32, UInt32) = (0, 0, 1, 1)
    private var viewportPoints: CGRect = CGRect(x: 0, y: 0, width: 1, height: 1)

    // ---- Soft keyboard (editbox text input) ----
    private var keyboardField: SiglusKeyboardField?
    private var keyboardActive = false
    /// Last caret rect the engine asked for, in logical game coordinates.
    private var lastImeRect: (x: Int, y: Int, w: Int, h: Int)?
    /// Field content already forwarded to the engine as committed text.
    private var imeCommittedPrefix = ""
    /// Pre-edit (in-composition) text currently mirrored into the engine.
    private var imePreeditText = ""
    /// VK-style codes expected by `siglus_ios_key_down` (0x08 backspace, 0x0D enter).
    static let engineKeyBackspace: Int32 = 0x08
    static let engineKeyEnter: Int32 = 0x0D

    init(gameRoot: String, onExit: @escaping () -> Void) {
        self.gameRoot = gameRoot
        self.onExit = onExit
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func loadView() {
        view = SiglusMetalView(frame: .zero)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        metalView.onTouch = { [weak self] phase, x, y in
            guard let self = self else { return }
            guard let h = self.handle else { return }
            let gamePoint = self.mapPointToGame(x: x, y: y)
            siglus_ios_touch(h, phase, gamePoint.x, gamePoint.y)
        }
        metalView.onRightButton = { [weak self] pressed in
            guard let self = self else { return }
            guard let h = self.handle else { return }
            siglus_ios_right_button(h, pressed ? 1 : 0)
        }
        // The wheel is a delta, so it needs no viewport mapping.
        metalView.onWheel = { [weak self] deltaY in
            guard let self = self else { return }
            guard let h = self.handle else { return }
            siglus_ios_wheel(h, deltaY)
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()

        let sizePoints = view.bounds.size
        if sizePoints.width <= 0 || sizePoints.height <= 0 { return }

        let screen = view.window?.screen ?? UIScreen.main
        let scale = screen.scale
        metalView.configureScale(CGFloat(scale))

        let wPx = UInt32(max(1.0, (sizePoints.width * scale).rounded(.toNearestOrAwayFromZero)))
        let hPx = UInt32(max(1.0, (sizePoints.height * scale).rounded(.toNearestOrAwayFromZero)))
        metalView.configureDrawableSize(CGSize(width: CGFloat(wPx), height: CGFloat(hPx)))
        recomputeViewport(wPx: wPx, hPx: hPx, scale: scale, reason: "layout")

        if handle == nil {
            createEngineIfNeeded(wPx: wPx, hPx: hPx, scale: scale)
        } else {
            if wPx != lastDrawableSizePx.0 || hPx != lastDrawableSizePx.1 || scale != lastScale {
                lastDrawableSizePx = (wPx, hPx)
                lastScale = scale
                siglus_ios_resize_viewport(handle, wPx, hPx, viewportPx.0, viewportPx.1, viewportPx.2, viewportPx.3)
            }
        }
        if keyboardActive {
            positionKeyboardField()
        }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)

        if #available(iOS 16.0, *) {
            if let scene = view.window?.windowScene {
                scene.requestGeometryUpdate(.iOS(interfaceOrientations: .landscape))
            }
        }

        setNeedsStatusBarAppearanceUpdate()
        startDisplayLink()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        hideKeyboard()
        stopDisplayLink()
    }

    deinit {
        stopDisplayLink()
        if handle != nil {
            siglus_ios_set_native_messagebox_callback(handle, nil, nil)
            siglus_ios_destroy(handle)
            handle = nil
        }
    }

    private func createEngineIfNeeded(wPx: UInt32, hPx: UInt32, scale: Double) {
        // The Rust kira/cpal device is opened inside siglus_ios_create, so the
        // audio session has to be active before that call.
        GameAudioSession.configure()

        let viewPtr = UnsafeMutableRawPointer(Unmanaged.passUnretained(metalView).toOpaque())

        gameRoot.withCString { gameC in
            let hnd = siglus_ios_create(viewPtr, wPx, hPx, scale, gameC)
            self.handle = hnd
            if hnd != nil {
                var lw: UInt32 = 1280
                var lh: UInt32 = 720
                siglus_ios_logical_size(hnd, &lw, &lh)
                self.logicalSize = (max(1, lw), max(1, lh))
                self.recomputeViewport(wPx: wPx, hPx: hPx, scale: scale, reason: "create")
                siglus_ios_resize_viewport(hnd, wPx, hPx, self.viewportPx.0, self.viewportPx.1, self.viewportPx.2, self.viewportPx.3)
                let userData = UnsafeMutableRawPointer(Unmanaged.passUnretained(self).toOpaque())
                siglus_ios_set_native_messagebox_callback(hnd, siglus_ios_messagebox_callback, userData)
            }
            self.lastDrawableSizePx = (wPx, hPx)
            self.lastScale = scale
        }

        if handle == nil {
            onExit()
        }
    }

    private func recomputeViewport(wPx: UInt32, hPx: UInt32, scale: Double, reason: String) {
        let lw = Double(max(1, logicalSize.0))
        let lh = Double(max(1, logicalSize.1))
        let sw = Double(max(1, wPx))
        let sh = Double(max(1, hPx))
        let fit = min(sw / lw, sh / lh)
        let vw = UInt32(max(1.0, min(sw, (lw * fit).rounded())))
        let vh = UInt32(max(1.0, min(sh, (lh * fit).rounded())))
        let vx = (max(1, wPx) - vw) / 2
        let vy = (max(1, hPx) - vh) / 2
        viewportPx = (vx, vy, vw, vh)
        viewportPoints = CGRect(
            x: CGFloat(Double(vx) / max(scale, 1.0)),
            y: CGFloat(Double(vy) / max(scale, 1.0)),
            width: CGFloat(Double(vw) / max(scale, 1.0)),
            height: CGFloat(Double(vh) / max(scale, 1.0))
        )
        logViewport(reason: reason, wPx: wPx, hPx: hPx, scale: scale)
    }

    private func mapPointToGame(x: Double, y: Double) -> (x: Double, y: Double) {
        let rect = viewportPoints
        let gx = (x - Double(rect.minX)) * Double(logicalSize.0) / max(Double(rect.width), 1.0)
        let gy = (y - Double(rect.minY)) * Double(logicalSize.1) / max(Double(rect.height), 1.0)
        return (gx, gy)
    }

    private func logViewport(reason: String, wPx: UInt32, hPx: UInt32, scale: Double) {
        let orientation = view.window?.windowScene?.interfaceOrientation.rawValue ?? -1
        let insets = view.safeAreaInsets
        let drawable = (metalView.layer as? CAMetalLayer)?.drawableSize ?? .zero
        print(
            "[SIGLUS_IOS_VIEWPORT] swift reason=\(reason) bounds_points=\(view.bounds.width)x\(view.bounds.height) " +
            "screen_scale=\(scale) drawable_px=\(wPx)x\(hPx) layer_drawable=\(drawable.width)x\(drawable.height) " +
            "safe_area=(\(insets.top),\(insets.left),\(insets.bottom),\(insets.right)) orientation=\(orientation) " +
            "rust_resize=\(wPx)x\(hPx) logical=\(logicalSize.0)x\(logicalSize.1) " +
            "viewport_px=\(viewportPx.2)x\(viewportPx.3)+\(viewportPx.0)+\(viewportPx.1) " +
            "viewport_points=\(viewportPoints.width)x\(viewportPoints.height)+\(viewportPoints.minX)+\(viewportPoints.minY)"
        )
    }

    private func startDisplayLink() {
        if displayLink != nil { return }
        let link = CADisplayLink(target: self, selector: #selector(onDisplayLink(_:)))
        link.add(to: .main, forMode: .common)
        displayLink = link
        lastTimestamp = nil
    }

    private func stopDisplayLink() {
        displayLink?.invalidate()
        displayLink = nil
        lastTimestamp = nil
    }

    @objc private func onDisplayLink(_ link: CADisplayLink) {
        guard let handle else { return }

        let now = link.timestamp
        let dtSec: Double
        if let last = lastTimestamp {
            dtSec = now - last
        } else {
            dtSec = link.duration
        }
        lastTimestamp = now

        let clamped = min(max(dtSec, 0.0), 0.2)
        let dtMs = UInt32((clamped * 1000.0).rounded(.toNearestOrAwayFromZero))

        let status = siglus_ios_step(handle, dtMs)
        // One pump done: a release that waited for it can now go out.
        metalView.notePump()
        if status == 1 {
            print("[SIGLUS_IOS_STATUS] swift engine requested exit; returning to launcher")
            onExit()
        } else if status != 0 {
            print("[SIGLUS_IOS_ERROR] swift engine step failed status=\(status); keeping player open for diagnostics")
            stopDisplayLink()
        } else {
            // Pumped: whether an editbox owns focus now decides the keyboard state.
            updateKeyboardVisibility()
        }
    }

    func showNativeMessagebox(requestId: UInt64, kind: Int32, title: String, message: String) {
        guard let handle else {
            return
        }
        let alert = UIAlertController(title: title.isEmpty ? "Siglus" : title, message: message, preferredStyle: .alert)

        switch kind {
        case 0:
            alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 0)
            })
        case 1:
            alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 0)
            })
            alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 1)
            })
        case 2:
            alert.addAction(UIAlertAction(title: "Yes", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 0)
            })
            alert.addAction(UIAlertAction(title: "No", style: .cancel) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 1)
            })
        case 3:
            alert.addAction(UIAlertAction(title: "Yes", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 0)
            })
            alert.addAction(UIAlertAction(title: "No", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 1)
            })
            alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 2)
            })
        default:
            alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in
                siglus_ios_submit_messagebox_result(handle, requestId, 0)
            })
        }

        if presentedViewController != nil {
            dismiss(animated: false) { [weak self] in
                self?.present(alert, animated: true)
            }
        } else {
            present(alert, animated: true)
        }
    }

    // MARK: - Soft keyboard

    private func ensureKeyboardField() -> SiglusKeyboardField {
        if let f = keyboardField { return f }
        let f = SiglusKeyboardField(frame: CGRect(x: 0, y: 0, width: 1, height: 1))
        f.delegate = self
        f.backgroundColor = .clear
        f.textColor = .clear
        f.tintColor = .clear
        f.borderStyle = .none
        f.autocorrectionType = .no
        f.autocapitalizationType = .none
        f.smartDashesType = .no
        f.smartQuotesType = .no
        f.font = UIFont.systemFont(ofSize: 1)
        f.onDeleteWhenEmpty = { [weak self] in
            self?.sendEngineKey(SiglusPlayerViewController.engineKeyBackspace)
        }
        view.addSubview(f)
        keyboardField = f
        NotificationCenter.default.addObserver(
            forName: UITextField.textDidChangeNotification,
            object: f,
            queue: .main
        ) { [weak self] _ in
            self?.syncTextFromField()
        }
        return f
    }

    /// Ask the engine every frame whether a focused editbox wants text input,
    /// and raise or lower the keyboard to match.
    private func updateKeyboardVisibility() {
        guard let handle else { return }
        var rect: [Int32] = [0, 0, 0, 0]
        let wants = siglus_ios_ime_area(handle, &rect) != 0
        if wants {
            let w = Int(max(1, rect[2]))
            let h = Int(max(1, rect[3]))
            let moved = lastImeRect.map {
                $0.x != Int(rect[0]) || $0.y != Int(rect[1]) || $0.w != w || $0.h != h
            } ?? true
            lastImeRect = (Int(rect[0]), Int(rect[1]), w, h)
            if !keyboardActive {
                keyboardActive = true
                imeCommittedPrefix = ""
                imePreeditText = ""
                let f = ensureKeyboardField()
                f.text = ""
                positionKeyboardField()
                f.becomeFirstResponder()
            } else if moved {
                positionKeyboardField()
            }
        } else if keyboardActive {
            hideKeyboard()
        }
    }

    /// Map the caret rect (logical game coordinates) through the aspect-fit
    /// viewport so the conversion UI anchors near the editbox itself.
    private func positionKeyboardField() {
        guard let f = keyboardField, let r = lastImeRect else { return }
        let sx = Double(viewportPoints.width) / Double(max(1, logicalSize.0))
        let sy = Double(viewportPoints.height) / Double(max(1, logicalSize.1))
        let x = viewportPoints.minX + Double(r.x) * sx
        let y = viewportPoints.minY + Double(r.y) * sy
        f.frame = CGRect(
            x: x, y: y,
            width: max(1.0, Double(r.w) * sx),
            height: max(1.0, Double(r.h) * sy)
        )
    }

    private func hideKeyboard() {
        guard keyboardActive else { return }
        keyboardActive = false
        lastImeRect = nil
        if let f = keyboardField {
            if !imePreeditText.isEmpty {
                siglus_ios_ime_preedit(handle, nil, -1, -1)
            }
            f.resignFirstResponder()
            f.text = ""
        }
        imePreeditText = ""
        imeCommittedPrefix = ""
    }

    /// The field carries the in-composition (marked) text plus what the user has
    /// settled.  The settled part is diffed against what was already forwarded
    /// and sent to the VM (additions as committed text, removals as backspaces);
    /// the marked part is mirrored as the engine-side preedit.  Once a
    /// composition settles, the field is emptied again.
    private func syncTextFromField() {
        guard keyboardActive, let handle, let f = keyboardField else { return }
        let full = f.text ?? ""
        var markedText: String?
        var markedStart: Int?
        if let input = f as? UITextInput,
           let markedRange = input.markedTextRange,
           let marked = input.text(in: markedRange), !marked.isEmpty {
            markedText = marked
            markedStart = input.offset(from: input.beginningOfDocument, to: markedRange.start)
        }
        let utf16 = Array(full.utf16)
        let committed = String(
            decoding: Array(utf16.prefix(min(markedStart ?? utf16.count, utf16.count))),
            as: UTF16.self
        )
        forwardCommitted(committed, to: handle)

        let preedit = markedText ?? ""
        if preedit != imePreeditText {
            if preedit.isEmpty {
                siglus_ios_ime_preedit(handle, nil, -1, -1)
            } else {
                let n = Int32(preedit.utf16.count)
                preedit.withCString { siglus_ios_ime_preedit(handle, $0, n, n) }
            }
            imePreeditText = preedit
        }

        if markedText == nil && !committed.isEmpty {
            f.text = ""
            imeCommittedPrefix = ""
        }
    }

    private func forwardCommitted(_ committed: String, to handle: UnsafeMutableRawPointer) {
        guard committed != imeCommittedPrefix else { return }
        if committed.hasPrefix(imeCommittedPrefix) {
            let tail = String(committed.dropFirst(imeCommittedPrefix.count))
            if !tail.isEmpty {
                tail.withCString { siglus_ios_text_input(handle, $0) }
            }
        } else if imeCommittedPrefix.hasPrefix(committed) {
            for _ in 0..<(imeCommittedPrefix.count - committed.count) {
                sendEngineKey(SiglusPlayerViewController.engineKeyBackspace)
            }
        } else {
            let newChars = Array(committed)
            let oldChars = Array(imeCommittedPrefix)
            var common = 0
            while common < newChars.count && common < oldChars.count && newChars[common] == oldChars[common] {
                common += 1
            }
            for _ in 0..<(imeCommittedPrefix.count - common) {
                sendEngineKey(SiglusPlayerViewController.engineKeyBackspace)
            }
            let tail = String(committed.dropFirst(common))
            if !tail.isEmpty {
                tail.withCString { siglus_ios_text_input(handle, $0) }
            }
        }
        imeCommittedPrefix = committed
    }

    /// One VM keypress as a down/up pair; codes are VK values (0x08, 0x0D).
    private func sendEngineKey(_ code: Int32) {
        guard let handle else { return }
        siglus_ios_key_down(handle, code)
        siglus_ios_key_up(handle, code)
    }

    // MARK: - Fullscreen / orientation (mobile semantics)

    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }

    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }
    override var preferredInterfaceOrientationForPresentation: UIInterfaceOrientation { .landscapeRight }
}

// MARK: - Soft-keyboard text delegate

extension SiglusPlayerViewController: UITextFieldDelegate {
    /// The keyboard's return key: anything still in composition is settled by
    /// the IME itself before this fires, so the remaining job is to hand the VM
    /// the Enter that confirms the editbox, like the desktop Return key.
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if !imePreeditText.isEmpty {
            siglus_ios_ime_preedit(handle, nil, -1, -1)
            imePreeditText = ""
        }
        textField.text = ""
        imeCommittedPrefix = ""
        sendEngineKey(SiglusPlayerViewController.engineKeyEnter)
        return true
    }
}

// MARK: - SwiftUI bridge

struct SiglusPlayerContainer: UIViewControllerRepresentable {
    let gameRoot: String
    let onExit: () -> Void

    func makeUIViewController(context: Context) -> SiglusPlayerViewController {
        SiglusPlayerViewController(gameRoot: gameRoot, onExit: onExit)
    }

    func updateUIViewController(_ uiViewController: SiglusPlayerViewController, context: Context) {
        // No-op
    }
}

struct SiglusPlayerScreen: View {
    @EnvironmentObject var library: GameLibrary
    let game: GameEntry

    var body: some View {
        SiglusPlayerContainer(
            gameRoot: game.rootPath,
            onExit: {
                DispatchQueue.main.async {
                    library.activeGame = nil
                }
            }
        )
        .ignoresSafeArea()
        .statusBarHidden(true)
    }
}
