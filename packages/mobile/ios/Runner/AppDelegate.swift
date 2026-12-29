import AVFoundation
import Flutter
import UIKit
import UserNotifications

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private var notices: FlutterMethodChannel?
  /// The conversation of a notification touched before the app was ready.
  private var touched: String?
  private var voice: Voice?

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    UNUserNotificationCenter.current().delegate = self
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    let channel = FlutterMethodChannel(
      name: "arccode/notices", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    channel.setMethodCallHandler { [weak self] call, reply in
      switch call.method {
      case "begin":
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { allowed, _ in
          DispatchQueue.main.async {
            if allowed { UIApplication.shared.registerForRemoteNotifications() }
            reply(allowed)
          }
        }
      case "touched":
        reply(self?.touched)
        self?.touched = nil
      default:
        reply(FlutterMethodNotImplemented)
      }
    }
    notices = channel
    voice = Voice(engineBridge.applicationRegistrar.messenger())
  }

  override func application(
    _ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data
  ) {
    let token = deviceToken.map { String(format: "%02x", $0) }.joined()
    notices?.invokeMethod("token", arguments: ["token": token, "sandbox": Self.sandbox])
  }

  /// Whether Xcode signed this app: Apple then has another address to notify it. The ones of the
  /// App Store carry no profile.
  private static let sandbox: Bool = {
    guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"),
      let profile = try? Data(contentsOf: url),
      let start = profile.range(of: Data("<key>aps-environment</key>".utf8))
    else { return false }
    let after = profile[start.upperBound...].prefix(60)
    return after.range(of: Data("development".utf8)) != nil
  }()

  override func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    if let session = response.notification.request.content.userInfo["session"] as? String {
      touched = session
      notices?.invokeMethod("touched", arguments: nil)
    }
    completionHandler()
  }

  /// The app shows by itself what happens while it is open.
  override func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
    withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    completionHandler([])
  }
}

/// Reads replies aloud with the voices of the iPhone, and hands a text to another app.
private final class Voice: NSObject, AVSpeechSynthesizerDelegate {
  private let speaker = AVSpeechSynthesizer()
  private let channel: FlutterMethodChannel

  init(_ messenger: FlutterBinaryMessenger) {
    channel = FlutterMethodChannel(name: "arccode/voice", binaryMessenger: messenger)
    super.init()
    speaker.delegate = self
    channel.setMethodCallHandler { [weak self] call, reply in
      let text = call.arguments as? String ?? ""
      switch call.method {
      case "say": self?.say(text)
      case "hush": self?.speaker.stopSpeaking(at: .immediate)
      case "share": self?.share(text)
      default: return reply(FlutterMethodNotImplemented)
      }
      reply(nil)
    }
  }

  private func say(_ text: String) {
    speaker.stopSpeaking(at: .immediate)
    // Heard even when the iPhone is on silent, as it was asked for.
    try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio, options: .duckOthers)
    try? AVAudioSession.sharedInstance().setActive(true)
    let words = AVSpeechUtterance(string: text)
    let tagger = NSLinguisticTagger(tagSchemes: [.language], options: 0)
    tagger.string = text
    if let language = tagger.dominantLanguage { words.voice = AVSpeechSynthesisVoice(language: language) }
    speaker.speak(words)
  }

  private func share(_ text: String) {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    guard var top = scenes.flatMap(\.windows).first(where: \.isKeyWindow)?.rootViewController else { return }
    while let next = top.presentedViewController { top = next }
    let sheet = UIActivityViewController(activityItems: [text], applicationActivities: nil)
    sheet.popoverPresentationController?.sourceView = top.view
    top.present(sheet, animated: true)
  }

  /// Another text may have taken the place of the one that ends.
  private func ended() {
    guard !speaker.isSpeaking else { return }
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    channel.invokeMethod("ended", arguments: nil)
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
    ended()
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
    ended()
  }
}
