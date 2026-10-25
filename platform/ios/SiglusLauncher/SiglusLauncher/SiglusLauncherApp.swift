import SwiftUI
import AVFoundation

@main
struct SiglusLauncherApp: App {
    @StateObject private var library = GameLibrary()

    init() {
        registerSystemFontsForGames()
        GameAudioSession.configure()
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(library)
        }
    }
}

/// CoreAudio output stays silent on iOS unless the shared audio session is
/// configured and active: the undeclared category obeys the Ring/Silent switch
/// and can route game audio to the receiver instead of the speaker.
enum GameAudioSession {
    static func configure() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [.defaultToSpeaker])
            try session.setActive(true)
        } catch {
            print("[SIGLUS_IOS_AUDIO] swift audio session setup failed: \(error)")
        }
        _ = interruptionHandlers
    }

    /// A call or a locked screen deactivates the session; without re-activating
    /// it on the way out, game audio stays silent for the rest of the run.
    private static let interruptionHandlers: Void = {
        let center = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        _ = center.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: session,
            queue: .main
        ) { note in
            let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            guard type == AVAudioSession.InterruptionType.wasEnded.rawValue else { return }
            configure()
        }
        _ = center.addObserver(
            forName: AVAudioSession.mediaServicesWereResetNotification,
            object: session,
            queue: .main
        ) { _ in
            configure()
        }
    }()
}
