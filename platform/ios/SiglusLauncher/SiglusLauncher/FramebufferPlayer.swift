import SwiftUI
import UIKit
import QuartzCore

// MARK: - Rust framebuffer runtime (RealLive, AVG32, UK2)

@_silgen_name("game_fb_open")
private func game_fb_open(_ root: UnsafePointer<CChar>, _ engine: UnsafePointer<CChar>?, _ nls: UnsafePointer<CChar>?, _ errorOut: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> OpaquePointer?

@_silgen_name("game_fb_step")
private func game_fb_step(_ game: OpaquePointer?, _ dtMs: UInt32) -> Int32

@_silgen_name("game_fb_frame")
private func game_fb_frame(_ game: OpaquePointer?, _ width: UnsafeMutablePointer<UInt32>?, _ height: UnsafeMutablePointer<UInt32>?) -> UnsafePointer<UInt8>?

@_silgen_name("game_fb_pointer_move")
private func game_fb_pointer_move(_ game: OpaquePointer?, _ x: Int32, _ y: Int32)

@_silgen_name("game_fb_pointer_button")
private func game_fb_pointer_button(_ game: OpaquePointer?, _ button: Int32, _ pressed: Int32)

@_silgen_name("game_fb_wheel")
private func game_fb_wheel(_ game: OpaquePointer?, _ up: Int32)

@_silgen_name("game_fb_key")
private func game_fb_key(_ game: OpaquePointer?, _ code: UInt32, _ pressed: Int32)

@_silgen_name("game_fb_text")
private func game_fb_text(_ game: OpaquePointer?, _ text: UnsafePointer<CChar>?)

/// 1 while an in-game text field wants typed text; `outXywh` then receives the
/// caret rect (x, y, w, h) in frame pixels.
@_silgen_name("game_fb_ime_area")
private func game_fb_ime_area(_ game: OpaquePointer?, _ outXywh: UnsafeMutablePointer<Int32>?) -> Int32

@_silgen_name("game_fb_close")
private func game_fb_close(_ game: OpaquePointer?)

@_silgen_name("game_string_free")
private func game_string_free(_ ptr: UnsafeMutablePointer<CChar>?)

private enum FbKey {
    static let enter: UInt32 = 1
    static let escape: UInt32 = 2
    static let backspace: UInt32 = 12
    static let ctrl: UInt32 = 14
}

/// Presents the RGBA frames of a software-rendered engine, letterboxed with
/// nearest-neighbour scaling, and turns touches into mouse input:
/// tap = left click, two-finger tap = right click (menu / back),
/// drag = pointer move, vertical two-finger swipe = wheel.
final class FramebufferGameView: UIView {
    fileprivate var game: OpaquePointer?
    fileprivate var frameSize = CGSize(width: 640, height: 480)

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        isMultipleTouchEnabled = true
        layer.contentsGravity = .resizeAspect
        layer.magnificationFilter = .nearest
        layer.minificationFilter = .linear
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// The letterboxed rectangle the frame occupies, in view points.
    private var contentRect: CGRect {
        let bounds = self.bounds
        let scale = min(bounds.width / frameSize.width, bounds.height / frameSize.height)
        let w = frameSize.width * scale
        let h = frameSize.height * scale
        return CGRect(x: (bounds.width - w) / 2, y: (bounds.height - h) / 2, width: w, height: h)
    }

    private func gamePoint(_ p: CGPoint) -> (Int32, Int32) {
        let rect = contentRect
        let x = (p.x - rect.minX) * frameSize.width / max(rect.width, 1)
        let y = (p.y - rect.minY) * frameSize.height / max(rect.height, 1)
        let cx = min(max(x, 0), frameSize.width - 1)
        let cy = min(max(y, 0), frameSize.height - 1)
        return (Int32(cx), Int32(cy))
    }

    /// Maps a caret rect given in frame pixels into this view's point space, so a
    /// keyboard anchor can sit on the field the engine is drawing.
    func rectInPoints(_ x: Int32, _ y: Int32, _ w: Int32, _ h: Int32) -> CGRect {
        let rect = contentRect
        let sx = rect.width / max(frameSize.width, 1)
        let sy = rect.height / max(frameSize.height, 1)
        return CGRect(
            x: rect.minX + CGFloat(x) * sx,
            y: rect.minY + CGFloat(y) * sy,
            width: max(1.0, CGFloat(w) * sx),
            height: max(1.0, CGFloat(h) * sy)
        )
    }

    func display(pixels: UnsafePointer<UInt8>, width: Int, height: Int) {
        frameSize = CGSize(width: width, height: height)
        let bytes = width * height * 4
        guard let data = CFDataCreate(nil, pixels, bytes),
              let provider = CGDataProvider(data: data),
              let image = CGImage(
                width: width, height: height,
                bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                provider: provider, decode: nil, shouldInterpolate: false,
                intent: .defaultIntent)
        else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.contents = image
        CATransaction.commit()
    }

    private var twoFingerStart: CGPoint? = nil
    private var twoFingerScrolled = false
    private var tracking = false

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let all = event?.allTouches ?? touches
        if all.count >= 2 {
            twoFingerStart = centroid(all)
            twoFingerScrolled = false
            if tracking {
                // A second finger turns the gesture into a right click / scroll, so
                // the left button the first finger pressed has to be released here;
                // otherwise it stays held and the engine sees left+right together.
                tracking = false
                game_fb_pointer_button(game, 0, 0)
            }
            return
        }
        guard let t = touches.first else { return }
        let (x, y) = gamePoint(t.location(in: self))
        game_fb_pointer_move(game, x, y)
        game_fb_pointer_button(game, 0, 1)
        tracking = true
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        let all = event?.allTouches ?? touches
        if let start = twoFingerStart, all.count >= 2 {
            let now = centroid(all)
            let dy = now.y - start.y
            if abs(dy) > 24 {
                game_fb_wheel(game, dy > 0 ? 1 : 0)
                twoFingerStart = now
                twoFingerScrolled = true
            }
            return
        }
        guard tracking, let t = touches.first else { return }
        let (x, y) = gamePoint(t.location(in: self))
        game_fb_pointer_move(game, x, y)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        if twoFingerStart != nil {
            let remaining = (event?.allTouches ?? touches).filter { $0.phase != .ended && $0.phase != .cancelled }
            if remaining.isEmpty {
                if !twoFingerScrolled {
                    game_fb_pointer_button(game, 1, 1)
                    game_fb_pointer_button(game, 1, 0)
                }
                twoFingerStart = nil
            }
            return
        }
        guard tracking, let t = touches.first else { return }
        let (x, y) = gamePoint(t.location(in: self))
        game_fb_pointer_move(game, x, y)
        game_fb_pointer_button(game, 0, 0)
        tracking = false
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if tracking {
            game_fb_pointer_button(game, 0, 0)
        }
        tracking = false
        twoFingerStart = nil
    }

    private func centroid(_ touches: Set<UITouch>) -> CGPoint {
        var x: CGFloat = 0
        var y: CGFloat = 0
        for t in touches {
            let p = t.location(in: self)
            x += p.x
            y += p.y
        }
        let n = CGFloat(max(touches.count, 1))
        return CGPoint(x: x / n, y: y / n)
    }
}

// MARK: - Soft-keyboard anchor

/// A 1px invisible text field that owns the keyboard while the game draws its
/// own text field.  The engine stores and renders the typed text, so this field
/// is only the responder the system keyboard (and its Japanese conversion)
/// talks to: committed characters are forwarded to the runtime and the field is
/// emptied again.  A delete on the empty field is the soft keyboard's backspace.
final class FramebufferKeyboardField: UITextField {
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

final class FramebufferPlayerViewController: UIViewController {
    private let game: GameEntry
    private let onExit: () -> Void
    private var handle: OpaquePointer? = nil
    private var displayLink: CADisplayLink? = nil
    private var lastTimestamp: CFTimeInterval? = nil
    private var skipHeld = false
    private let gameView = FramebufferGameView(frame: .zero)
    /// Game surface plus keyboard anchor, panned up together so the row being
    /// typed into clears the keyboard without shrinking the picture.
    private let stage = UIView()
    private let toolbar = UIStackView()
    private var skipButton: UIButton? = nil

    // ---- Soft keyboard (in-game text fields) ----
    private var keyboardField: FramebufferKeyboardField?
    private var keyboardActive = false
    /// Last caret rect the runtime asked for, as {x, y, w, h} in frame pixels.
    private var lastImeRect: [Int32]?
    /// Field content already forwarded to the runtime as committed text.
    private var imeCommittedPrefix = ""
    /// Height the keyboard currently occupies at the bottom of the screen.
    private var keyboardHeight: CGFloat = 0
    /// Gap kept between the caret and the top edge of the keyboard.
    private static let caretClearance: CGFloat = 20

    init(game: GameEntry, onExit: @escaping () -> Void) {
        self.game = game
        self.onExit = onExit
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = UIView()
        view.backgroundColor = .black
        stage.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stage)
        gameView.translatesAutoresizingMaskIntoConstraints = false
        stage.addSubview(gameView)
        NSLayoutConstraint.activate([
            stage.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            stage.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stage.topAnchor.constraint(equalTo: view.topAnchor),
            stage.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            gameView.leadingAnchor.constraint(equalTo: stage.leadingAnchor),
            gameView.trailingAnchor.constraint(equalTo: stage.trailingAnchor),
            gameView.topAnchor.constraint(equalTo: stage.topAnchor),
            gameView.bottomAnchor.constraint(equalTo: stage.bottomAnchor),
        ])

        toolbar.axis = .vertical
        toolbar.spacing = 10
        toolbar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(toolbar)
        NSLayoutConstraint.activate([
            toolbar.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -8),
            toolbar.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 8),
        ])
        toolbar.addArrangedSubview(makeButton("xmark", #selector(exitTapped)))
        toolbar.addArrangedSubview(makeButton("list.bullet", #selector(menuTapped)))
        let skip = makeButton("forward.fill", #selector(skipTapped))
        skipButton = skip
        toolbar.addArrangedSubview(skip)
    }

    private func makeButton(_ symbol: String, _ action: Selector) -> UIButton {
        let button = UIButton(type: .system)
        button.setImage(UIImage(systemName: symbol), for: .normal)
        button.tintColor = .white
        button.backgroundColor = UIColor.black.withAlphaComponent(0.35)
        button.layer.cornerRadius = 18
        button.widthAnchor.constraint(equalToConstant: 36).isActive = true
        button.heightAnchor.constraint(equalToConstant: 36).isActive = true
        button.addTarget(self, action: action, for: .touchUpInside)
        return button
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        let center = NotificationCenter.default
        for name in [UIResponder.keyboardWillChangeFrameNotification,
                     UIResponder.keyboardDidChangeFrameNotification] {
            center.addObserver(self, selector: #selector(keyboardFrameChanged(_:)), name: name, object: nil)
        }
        center.addObserver(self, selector: #selector(keyboardWillHide(_:)),
                           name: UIResponder.keyboardWillHideNotification, object: nil)
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if #available(iOS 16.0, *) {
            view.window?.windowScene?.requestGeometryUpdate(.iOS(interfaceOrientations: .landscape))
        }
        if handle == nil {
            open()
        }
        startDisplayLink()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stopDisplayLink()
        hideKeyboard()
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
        stopDisplayLink()
        if let handle {
            game_fb_close(handle)
        }
    }

    private func open() {
        GameAudioSession.configure()

        var error: UnsafeMutablePointer<CChar>? = nil
        let opened: OpaquePointer? = game.rootPath.withCString { root in
            game.engine.withCString { engine in
                if let nls = game.nls {
                    return nls.withCString { game_fb_open(root, engine, $0, &error) }
                }
                return game_fb_open(root, engine, nil, &error)
            }
        }
        handle = opened
        gameView.game = opened
        if opened == nil {
            var message = "The game could not be started."
            if let error {
                message = String(cString: error)
                game_string_free(error)
            }
            let alert = UIAlertController(title: game.title, message: message, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: "OK", style: .default) { [weak self] _ in self?.onExit() })
            present(alert, animated: true)
        }
    }

    private func startDisplayLink() {
        guard displayLink == nil, handle != nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(onFrame(_:)))
        if #available(iOS 15.0, *) {
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 60, preferred: 60)
        } else {
            link.preferredFramesPerSecond = 60
        }
        link.add(to: .main, forMode: .common)
        displayLink = link
        lastTimestamp = nil
    }

    private func stopDisplayLink() {
        displayLink?.invalidate()
        displayLink = nil
    }

    @objc private func onFrame(_ link: CADisplayLink) {
        guard let handle else { return }
        let dt = lastTimestamp.map { link.timestamp - $0 } ?? link.duration
        lastTimestamp = link.timestamp
        let dtMs = UInt32(min(max(dt, 0), 0.2) * 1000)
        if game_fb_step(handle, dtMs) != 0 {
            stopDisplayLink()
            onExit()
            return
        }
        var w: UInt32 = 0
        var h: UInt32 = 0
        if let pixels = game_fb_frame(handle, &w, &h), w > 0, h > 0 {
            gameView.display(pixels: pixels, width: Int(w), height: Int(h))
        }
        // Pumped: whether one of the game's own fields wants text now decides the keyboard.
        updateKeyboard()
    }

    // MARK: - Soft keyboard

    /// Ask the runtime every frame whether an in-game text field wants typed
    /// text, and raise or lower the keyboard to match.
    private func updateKeyboard() {
        guard let handle else { return }
        var rect: [Int32] = [0, 0, 0, 0]
        guard game_fb_ime_area(handle, &rect) != 0 else {
            if keyboardActive { hideKeyboard() }
            return
        }
        rect[2] = max(1, rect[2])
        rect[3] = max(1, rect[3])
        let moved = lastImeRect != rect
        lastImeRect = rect
        if !keyboardActive {
            keyboardActive = true
            imeCommittedPrefix = ""
            let f = ensureKeyboardField()
            f.text = ""
            positionKeyboardField()
            f.becomeFirstResponder()
        } else if moved {
            // The caret only advanced because text arrived: keep the IME session,
            // just follow it.
            positionKeyboardField()
        }
        updateCaretPan()
    }

    private func ensureKeyboardField() -> FramebufferKeyboardField {
        if let f = keyboardField { return f }
        let f = FramebufferKeyboardField(frame: .zero)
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
            self?.sendFbKey(FbKey.backspace)
        }
        stage.addSubview(f)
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

    /// Park the anchor on the caret so the IME's candidate UI opens next to the
    /// field the engine is drawing.
    private func positionKeyboardField() {
        guard let f = keyboardField, let r = lastImeRect else { return }
        f.frame = gameView.rectInPoints(r[0], r[1], r[2], r[3])
    }

    /// The keyboard overlays the game, and shrinking the picture to fit above it
    /// makes the scene unreadable, so slide the stage up only as far as the caret
    /// needs: the row being typed into clears the keyboard and nothing resizes.
    private func updateCaretPan() {
        guard keyboardActive, let r = lastImeRect else {
            stage.transform = .identity
            return
        }
        let caret = gameView.rectInPoints(r[0], r[1], r[2], r[3])
        let visibleBottom = view.bounds.height - keyboardHeight
        let shift = max(CGFloat(0), caret.maxY + Self.caretClearance - visibleBottom)
        stage.transform = CGAffineTransform(translationX: 0, y: -shift)
    }

    @objc private func keyboardFrameChanged(_ note: Notification) {
        guard let end = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue)?
            .cgRectValue else { return }
        let inView = view.convert(end, from: nil)
        keyboardHeight = max(0, view.bounds.height - inView.minY)
        updateCaretPan()
    }

    @objc private func keyboardWillHide(_ note: Notification) {
        keyboardHeight = 0
        updateCaretPan()
    }

    /// The field carries the in-composition (marked) text plus what the player has
    /// settled.  The settled part is diffed against what was already forwarded and
    /// handed to the runtime (additions as text, removals as backspaces); the
    /// marked part stays with the IME, which shows its own candidates.
    private func syncTextFromField() {
        guard keyboardActive, let handle, let f = keyboardField else { return }
        let markedStart = (f as? UITextInput).flatMap { input in
            input.markedTextRange.map { input.offset(from: input.beginningOfDocument, to: $0.start) }
        }
        let utf16 = Array((f.text ?? "").utf16)
        let committed = String(decoding: utf16.prefix(markedStart ?? utf16.count), as: UTF16.self)
        forwardCommitted(committed, to: handle)
        if markedStart == nil && !committed.isEmpty {
            f.text = ""
            imeCommittedPrefix = ""
        }
    }

    private func forwardCommitted(_ committed: String, to handle: OpaquePointer) {
        guard committed != imeCommittedPrefix else { return }
        if committed.hasPrefix(imeCommittedPrefix) {
            sendText(String(committed.dropFirst(imeCommittedPrefix.count)))
        } else if imeCommittedPrefix.hasPrefix(committed) {
            for _ in 0..<(imeCommittedPrefix.count - committed.count) {
                sendFbKey(FbKey.backspace)
            }
        } else {
            let newChars = Array(committed)
            let oldChars = Array(imeCommittedPrefix)
            var common = 0
            while common < newChars.count && common < oldChars.count && newChars[common] == oldChars[common] {
                common += 1
            }
            for _ in 0..<(imeCommittedPrefix.count - common) {
                sendFbKey(FbKey.backspace)
            }
            sendText(String(committed.dropFirst(common)))
        }
        imeCommittedPrefix = committed
    }

    private func sendText(_ text: String) {
        guard !text.isEmpty, let handle else { return }
        text.withCString { game_fb_text(handle, $0) }
    }

    /// One runtime keypress as a down/up pair.
    private func sendFbKey(_ code: UInt32) {
        guard let handle else { return }
        game_fb_key(handle, code, 1)
        game_fb_key(handle, code, 0)
    }

    private func hideKeyboard() {
        guard keyboardActive else { return }
        keyboardActive = false
        lastImeRect = nil
        imeCommittedPrefix = ""
        keyboardField?.resignFirstResponder()
        keyboardField?.text = ""
        stage.transform = .identity
    }

    @objc private func exitTapped() {
        let alert = UIAlertController(title: "Quit \(game.title)?", message: "Unsaved progress will be lost.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Quit", style: .destructive) { [weak self] _ in
            self?.stopDisplayLink()
            self?.onExit()
        })
        present(alert, animated: true)
    }

    @objc private func menuTapped() {
        guard let handle else { return }
        game_fb_pointer_button(handle, 1, 1)
        game_fb_pointer_button(handle, 1, 0)
    }

    @objc private func skipTapped() {
        guard let handle else { return }
        skipHeld.toggle()
        game_fb_key(handle, FbKey.ctrl, skipHeld ? 1 : 0)
        skipButton?.backgroundColor = skipHeld
            ? UIColor.systemBlue.withAlphaComponent(0.7)
            : UIColor.black.withAlphaComponent(0.35)
    }

    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }
    override var preferredInterfaceOrientationForPresentation: UIInterfaceOrientation { .landscapeRight }
}

// MARK: - Soft-keyboard text delegate

extension FramebufferPlayerViewController: UITextFieldDelegate {
    /// The keyboard's return key settles any open composition before this fires,
    /// so what is left is to hand the runtime the Enter that confirms the field.
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.text = ""
        imeCommittedPrefix = ""
        sendFbKey(FbKey.enter)
        return true
    }
}

struct FramebufferPlayerContainer: UIViewControllerRepresentable {
    let game: GameEntry
    let onExit: () -> Void

    func makeUIViewController(context: Context) -> FramebufferPlayerViewController {
        FramebufferPlayerViewController(game: game, onExit: onExit)
    }

    func updateUIViewController(_ uiViewController: FramebufferPlayerViewController, context: Context) {}
}

/// Chooses the player for the game's engine.
struct GamePlayerScreen: View {
    @EnvironmentObject var library: GameLibrary
    let game: GameEntry

    var body: some View {
        Group {
            if game.isSiglus {
                SiglusPlayerScreen(game: game)
            } else {
                FramebufferPlayerContainer(game: game) {
                    DispatchQueue.main.async { library.activeGame = nil }
                }
                .ignoresSafeArea()
                .statusBarHidden(true)
            }
        }
    }
}
