import Flutter
import UIKit
import UserNotifications

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private var notices: FlutterMethodChannel?
  /// The conversation of a notification touched before the app was ready.
  private var touched: String?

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
